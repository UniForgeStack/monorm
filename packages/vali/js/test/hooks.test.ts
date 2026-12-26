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
  const wrong = [true, 1, "text", {}, issue([]), ["text"], [null], [issue("name")], [issue([-1])], [issue([1.5])], [issue([null])], [issue([], 1)], [issue([], "a", null)], [issue([], "a", {}, 1)]];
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
