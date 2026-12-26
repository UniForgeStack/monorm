import assert from "node:assert/strict";
import { test } from "node:test";

import { type Issue, load, ValidationError } from "vali";

import { issues } from "./issues.js";

const SCHEMA = `
type Item {
  tags String[] @hook("noTags")
  data Json
}
type User {
  name String @alias("userName")
  item Item
  @@hook("goodUser")
}
type Plain {
  x Int @range(min: 1)
}
`;
interface User {
  name: string;
  item: { tags: string[]; data: unknown };
}
const user = () => ({ userName: "Ada", item: { tags: ["a"], data: { k: [1] } } });

type Hook = (value: never, context: unknown) => unknown;
const make = (noTags: Hook = () => {}, goodUser: Hook = () => {}) => {
  const { type } = load({ format: 1, mode: "strict", schema: SCHEMA, hooks: { noTags, goodUser } });
  return { User: type<User>("User"), Plain: type("Plain") };
};
const issue = (path: unknown, code: unknown = "x", parameters: unknown = {}, message: unknown = ""): Issue => ({ path, code, parameters, message }) as Issue;

test("a hook gets the value and the context", () => {
  const seen: unknown[][] = [];
  const see = (...given: unknown[]) => void seen.push(given);
  const { User } = make(see, see);
  const context = {};
  const value = User.parse(user(), { context });
  assert.deepEqual(seen, [[["a"], context], [value, context]]);
  assert.equal(seen[0]![1], context);
  seen.length = 0;
  User.parseJson(JSON.stringify(user()));
  assert.deepEqual(seen, [[["a"], undefined], [value, undefined]]);
});

test("check runs the hooks", () => {
  const seen: unknown[][] = [];
  const { User } = make(() => {}, (...given) => (seen.push(given), [issue(["name"])]));
  const value = { name: "Ada", item: { tags: ["a"], data: {} } };
  assert.deepEqual(issues(() => User.check(value, { context: 1 })), [["userName", "x"]]);
  assert.deepEqual(seen, [[value, 1]]);
  assert.deepEqual(User.check(value, { shapeOnly: true }), value);
});

test("a change that a hook makes is not in the value", () => {
  const { User } = make(
    (tags: string[]) => void tags.push("b"),
    (value: User) => {
      assert.deepEqual(value.item.tags, ["a"]);
      value.name = "Bob";
      value.item.tags.length = 0;
      (value.item.data as { k: number[] }).k.push(2);
    },
  );
  const data = user();
  assert.deepEqual(User.parse(data), { name: "Ada", item: { tags: ["a"], data: { k: [1] } } });
  assert.deepEqual(data, user());
});

test("an issue is as the hook gives it, and the object of the hook does not change", () => {
  const given = [issue(["name"], "domain", { allowed: Symbol.iterator }, "not allowed"), issue(["item", "tags", 0], "required")];
  for (const result of [given, new Set(given)]) {
    const { User } = make(undefined, () => result);
    for (const run of [() => User.parse(user()), () => User.parseJson(JSON.stringify(user()))]) {
      assert.throws(run, (error) => {
        assert.ok(error instanceof ValidationError);
        assert.deepEqual(error.issues, [{ ...given[0], path: ["userName"] }, given[1]]);
        return true;
      });
    }
  }
  assert.deepEqual(given[0]!.path, ["name"]);
});

test("the issues of a hook have a limit", () => {
  const { User } = make(undefined, function* () {
    for (;;) yield issue([]);
  });
  assert.equal(issues(() => User.parse(user())).length, 1_000);
});

test("an exception of a hook goes out as it is", () => {
  const mine = new RangeError("mine");
  const fail = () => {
    throw mine;
  };
  const later = function* () {
    yield issue([]);
    throw mine;
  };
  for (const { User } of [make(fail), make(later)]) assert.throws(() => User.parse(user()), (error) => error === mine);
  const { User, Plain } = make(undefined, () => Plain.parse({ x: 0 }));
  assert.deepEqual(issues(() => User.parse(user())), [["x", "range"]]);
});

interface Node {
  next?: Node;
  items: number[];
}
const DEEP = `
type Node {
  next Node? @optional
  items Int[] @default([])
  @@hook("node")
}
`;

test("the arguments of all hooks have one limit", () => {
  let calls = 0;
  const node = () => void (calls += 1);
  const Node = load({ format: 1, mode: "strict", schema: DEEP, hooks: { node } }).type<Node>("Node");
  const deep = (levels: number, count: number) => {
    let value: Node = { items: Array.from({ length: count }, (_, i) => i) };
    for (let level = 1; level < levels; level += 1) value = { next: value, items: [] };
    return value;
  };
  for (const run of [Node.parse, (value: Node) => Node.parseJson(JSON.stringify(value))]) {
    for (const [levels, count] of [[1, 200_000], [60, 100]] as const) {
      calls = 0;
      assert.deepEqual(run(deep(levels, count)), deep(levels, count));
      assert.equal(calls, levels);
    }
    calls = 0;
    // 60 arguments with 200,000 integers each are more than 10,000,000 values.
    assert.deepEqual(issues(() => run(deep(60, 200_000))), [["", "size"]]);
    assert.equal(calls, 0);
  }
});

test("the collector frees the hooks of a schema", async () => {
  const { bun } = process.versions;
  // In V8, an argument `true` can mean the young generation only.
  const gc = bun === undefined ? globalThis.gc as (() => void) | undefined : () => (globalThis as unknown as { Bun: { gc(force: boolean): void } }).Bun.gc(true);
  assert.ok(gc, "run the tests with `--expose-gc`");
  const freed = new Set<number>();
  const registry = new FinalizationRegistry<number>((index) => freed.add(index));
  const one = (index: number) => {
    // The hook uses its own type, as a module of hooks does.
    const hook = () => void types.Plain.parse({ x: 1 });
    const types = make(undefined, hook);
    types.User.parse(user());
    registry.register(hook, index);
    return new WeakRef(hook);
  };
  const made = Array.from({ length: 50 }, (_, index) => one(index));
  for (let turn = 0; turn < 20 && freed.size < 45; turn += 1) {
    await new Promise((done) => setTimeout(done, 5));
    gc();
  }
  // The stack can still hold the last ones.
  assert.ok(made.filter((hook) => hook.deref() === undefined).length >= 45, `${freed.size} of 50 are free`);
});

test("a hook is synchronous", async () => {
  const unhandled: unknown[] = [];
  const see = (error: unknown) => void unhandled.push(error);
  process.on("unhandledRejection", see);
  const { User } = make(async () => {
    throw new Error("not seen");
  });
  assert.throws(() => User.parse(user()), { name: "TypeError", message: /`noTags`.*synchronous/ });
  await new Promise((done) => setTimeout(done, 20));
  process.off("unhandledRejection", see);
  assert.deepEqual(unhandled, []);
});

test("a wrong result is a TypeError with the name of the hook", () => {
  const wrong = [true, 1, "text", {}, issue([]), ["text"], [null], [issue("name")], [issue([-1])], [issue([1.5])], [issue([null])], [issue([], 1)], [issue([], "a", null)], [issue([], "a", [])], [issue([], "a", [1])], [issue(["name", , "x"])], [issue(new Array(1))], [issue(["\ud800"])], [issue(["name\udc00x"])], [issue([], "a", {}, 1)]];
  for (const result of wrong) {
    const { User } = make(undefined, () => result);
    assert.throws(() => User.parse(user()), { name: "TypeError", message: /`goodUser`/ }, String(result));
  }
  assert.ok(make(undefined, () => null).User.parse(user()));
});

test("only `parse` runs a hook", () => {
  const fail = () => {
    throw new Error("ran");
  };
  const { User, Plain } = make(fail, fail);
  assert.deepEqual(Plain.parse({ x: 1 }), { x: 1 });
  const value = User.parse(user(), { shapeOnly: true });
  assert.deepEqual(User.dump(value), user());
  assert.deepEqual(JSON.parse(User.dumpJson(value)), user());
  assert.equal(User.jsonSchema().gaps.filter((gap) => JSON.stringify(gap).includes("goodUser")).length, 1);
  assert.throws(() => User.parse(user()), /ran/);
});
