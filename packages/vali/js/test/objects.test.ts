import assert from "node:assert/strict";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

import { load, type Type, ValidationError } from "vali";

import { Cat, Dog, Extra, Holder, Node, One, Pet, Role, Role$Type, Span, SpanPatch, Status, types, User, UserPatch } from "./generated/objects.js";
import { issues } from "./issues.js";

const ADA = { name: "Ada", email: "a@b.co" };

test("parseJson gives a plain object with its defaults", () => {
  const user = User.parseJson('{"name": "Ada", "email": "a@b.co"}');
  const { made, ...rest } = user;
  assert.deepEqual(rest, { name: "Ada", email: "a@b.co", role: "guest", status: "active", tags: [], pets: [] });
  assert.equal(Object.getPrototypeOf(user), Object.prototype);
  assert.ok(Math.abs(Date.now() - made.getTime()) < 60_000);
  assert.ok(!("note" in user));
  assert.equal(User.parse({ ...ADA, note: null }).note, null);
  assert.deepEqual(Object.keys(JSON.parse(User.dumpJson(user))), ["name", "email", "role", "status", "tags", "pets", "made"]);
});

test("a property with the value `undefined` is absent", () => {
  const user = User.parse({ ...ADA, note: undefined, role: undefined, other: undefined });
  assert.ok(!("note" in user) && user.role === "guest");
  assert.deepEqual(issues(() => User.parse({ ...ADA, name: undefined })), [["name", "required"]]);
  assert.ok(!("note" in (User.dump({ ...user, note: undefined } as unknown as User) as object)));
  assert.deepEqual(issues(() => User.dump({ ...user, name: undefined } as unknown as User)), [["name", "required"]]);
  assert.deepEqual(Node.parse({ value: 1, other: { a: undefined, b: 1 } }).other, { b: 1 });
  assert.deepEqual(issues(() => User.parse({ ...ADA, tags: ["a", undefined] })), [["tags.1", "type"]]);
  // eslint-disable-next-line no-sparse-arrays
  assert.deepEqual(issues(() => User.parse({ ...ADA, tags: [, "a"] })), [["tags.0", "type"]]);
  assert.deepEqual(issues(() => User.parse(undefined)), [["", "type"]]);
});

test("parse reads the keys of the JSON, and dump writes them", () => {
  const dog = Dog.parse({ kind: "dog", dogName: "Rex" });
  assert.deepEqual(dog, { kind: "dog", name: "Rex" });
  assert.deepEqual(Dog.dump(dog), { kind: "dog", dogName: "Rex" });
  assert.equal(Pet.dumpJson(dog), '{"kind":"dog","dogName":"Rex"}');
  assert.deepEqual(User.parse(User.dump(User.parse({ ...ADA, pets: [Dog.dump(dog)] }))).pets, [dog]);
  assert.deepEqual(issues(() => Pet.parse(dog)), [["dogName", "required"], ["name", "extra"]]);
  assert.deepEqual(issues(() => Pet.dump({ kind: "dog", dogName: "Rex" } as unknown as Pet)), [["dogName", "required"]]);
});

test("dump checks the types, but not the rules", () => {
  const user = { ...User.parse(ADA), name: "", email: "no", extra: 1 };
  assert.equal((User.dump(user) as { email: string }).email, "no");
  assert.ok(!("extra" in (User.dump(user) as object)));
  assert.deepEqual(issues(() => User.parse(user)), [["name", "length"], ["email", "pattern"]]);
  const wrong = { ...user, name: 5 } as unknown as User;
  assert.deepEqual(issues(() => User.dump(wrong)), [["name", "type"]]);
  assert.deepEqual(issues(() => User.dumpJson(wrong)), [["name", "type"]]);
  assert.deepEqual(issues(() => Cat.dump({ kind: "cat", lives: "3" } as unknown as Cat)), [["lives", "type"]]);
});

test("a union, an enum and a literal type", () => {
  const pet: Pet = Pet.parse({ kind: "cat", lives: 7 });
  assert.equal(pet.kind === "cat" && pet.lives, 7);
  for (const run of [() => Pet.parse({ kind: "cow" }), () => Pet.dump({ kind: "cow" } as unknown as Pet), () => Pet.dump({} as Pet)]) {
    assert.deepEqual(issues(run), [["kind", "discriminator"]]);
  }
  assert.equal(Role$Type.parse("admin"), Role.admin);
  assert.equal(Role$Type.dump(Role.admin), "admin");
  assert.equal(Status.parseJson('"off"'), "off");
  assert.equal(Status.dumpJson("off"), '"off"');
  assert.deepEqual(Holder.parse({ one: One.parse({ x: 1 }) }), { one: Extra.parse({ x: 1 }) });
  assert.deepEqual(Holder.dump({ one: { x: 1 } }), { one: { x: 1 } });
});

test("the types table has each type", () => {
  assert.deepEqual(Object.keys(types).sort(), ["Cat", "Dog", "Extra", "Holder", "Node", "One", "Pet", "Role", "Span", "SpanPatch", "Status", "User", "UserPatch"]);
  for (const [name, target] of Object.entries(types)) assert.equal(target.name, name);
  const some: Record<string, Type<unknown>> = types;
  assert.equal(some["User"], User);
  assert.ok(Object.isFrozen(User));
});

test("each function works on its own", () => {
  const { parse, parseJson, dump, dumpJson, jsonSchema } = Cat;
  const cats = [{ kind: "cat" }, { kind: "cat", lives: 2 }].map(parse);
  assert.deepEqual(cats, [{ kind: "cat", lives: 9 }, { kind: "cat", lives: 2 }]);
  const texts = cats.map(dumpJson);
  assert.deepEqual(texts.map(parseJson), cats);
  assert.deepEqual(cats.map(dump), cats);
  assert.ok(jsonSchema().schema["$defs"]);
});

test("the options", () => {
  const text = { kind: "cat", lives: "3" };
  assert.deepEqual(issues(() => Cat.parse(text)), [["lives", "type"]]);
  assert.deepEqual(issues(() => Cat.parse(text, { mode: undefined })), [["lives", "type"]]);
  assert.equal(Cat.parse(text, { mode: "lax" }).lives, 3);
  assert.equal(Cat.parse({ kind: "cat", lives: 0 }, { shapeOnly: true }).lives, 0);
  assert.throws(() => Cat.parse({}, { mode: "loose" as "lax" }), /strict/);
  for (const options of ["lax", null, true, { mode: 5 }, { mode: null }]) {
    assert.throws(() => Cat.parse({}, options as unknown as { mode: "lax" }), { name: "TypeError", message: /must be/ });
    assert.throws(() => Cat.parseJson("{}", options as unknown as { mode: "lax" }), { name: "TypeError", message: /must be/ });
  }
});

test("the mode of the settings", () => {
  const lax = load({ format: 1, mode: "lax", schema: "type Box {\n  v Int\n}\n" }).type<{ v: number }>("Box");
  assert.equal(lax.parse({ v: "3" }).v, 3);
  assert.deepEqual(issues(() => lax.parse({ v: "3" }, { mode: "strict" })), [["v", "type"]]);
  assert.deepEqual(issues(() => lax.dump({ v: "3" } as unknown as { v: number })), [["v", "type"]]);
});

test("a module of another format says to generate again", () => {
  assert.throws(() => load({ format: 99, mode: "strict", schema: "" }), /generate it again/);
});

test("jsonSchema gives the schema and the gaps", () => {
  const required = (output?: boolean) => (Cat.jsonSchema({ output }).schema["$defs"] as { Cat: { required: string[] } }).Cat.required;
  assert.deepEqual([required(), required(false), required(true)], [["kind"], ["kind"], ["kind", "lives"]]);
  const [gap, ...more] = Span.jsonSchema().gaps;
  assert.deepEqual([gap?.typeName, gap?.field, gap?.rule, more], ["Span", null, "@@check", []]);
  assert.ok(gap?.reason);
});

test("an error has its issues and not the input value", () => {
  const secret = "correct horse battery staple";
  try {
    User.parse({ name: secret, email: secret, pets: [{ kind: secret }] });
    assert.fail();
  } catch (error) {
    assert.ok(error instanceof ValidationError && error instanceof Error);
    assert.equal(error.name, "ValidationError");
    assert.equal(error.cause, undefined);
    const lines = error.message.split("\n");
    assert.equal(lines.length, 3);
    assert.equal(lines[0], `name: ${error.issues[0]?.message}`);
    assert.ok(lines[2]?.startsWith("pets[0].kind: "));
    assert.deepEqual(error.issues[0]?.parameters, { min: 1, max: 20, actual: secret.length });
    assert.ok(!`${error.stack}${JSON.stringify(error)}`.includes(secret));
  }
  try {
    Span.parse({ low: 1, high: 2 });
    assert.fail();
  } catch (error) {
    assert.ok(error instanceof ValidationError);
    assert.equal(error.issues[0]?.parameters["min"], 5n);
  }
});

test("only a plain object is an object", () => {
  class Kitten {
    kind = "cat";
  }
  for (const value of [new Kitten(), Object.assign(new Map(), ADA), new Set(), new Date(), [ADA], "x", 5, () => ADA, Symbol("a"), Object.create({ kind: "cat" })]) {
    assert.deepEqual(issues(() => Cat.parse(value)), [["", "type"]]);
  }
  assert.deepEqual(issues(() => Cat.parse(null)), [["", "null_not_allowed"]]);
  assert.equal(Cat.parse(Object.assign(Object.create(null), { kind: "cat" })).lives, 9);
  assert.equal(Cat.parse(runInNewContext('({ kind: "cat" })')).lives, 9);
  assert.equal(Cat.parse(new Proxy({ kind: "cat" }, {})).lives, 9);
});

test("only own enumerable keys that are strings count", () => {
  const hidden = Object.defineProperty({ kind: "cat", [Symbol("lives")]: 1 }, "lives", { value: 3, enumerable: false });
  assert.equal(Cat.parse(hidden).lives, 9);
  assert.deepEqual(Node.parse({ value: 1, other: { 5: 1, a: 2 } }).other, { 5: 1, a: 2 });
  assert.deepEqual(issues(() => Node.parse({ value: 1, other: { "\ud800": 1 } })), [["other", "type"]]);
});

test("a getter runs one time, and its error goes to the caller", () => {
  let runs = 0;
  const pet = {
    get kind() {
      runs += 1;
      return "cat";
    },
  };
  assert.equal(Pet.parse(pet).kind, "cat");
  assert.equal(runs, 1);
  const broken = new RangeError("broken");
  const value = {
    kind: "cat",
    get lives(): number {
      throw broken;
    },
  } as const;
  for (const run of [() => Pet.parse(value), () => Pet.dump(value), () => Pet.dumpJson(value)]) {
    assert.throws(run, (error) => error === broken);
  }
  const trap = new Proxy({}, { ownKeys: () => { throw broken; } });
  assert.throws(() => Pet.parse(trap), (error) => error === broken);
  assert.equal(Pet.parse({ kind: "cat" }).kind, "cat");
});

test("`__proto__` is an ordinary key", () => {
  const text = '{"value": 1, "__proto__": {"next": null}, "other": {"__proto__": {"a": 1}}}';
  for (const node of [Node.parseJson(text), Node.parse(JSON.parse(text))]) {
    assert.equal(Object.getPrototypeOf(node), Object.prototype);
    assert.ok(!("next" in node));
    const other = node.other as object;
    assert.equal(Object.getPrototypeOf(other), Object.prototype);
    assert.deepEqual(Object.keys(other), ["__proto__"]);
    assert.equal(Node.dumpJson(node), '{"value":1,"other":{"__proto__":{"a":1}}}');
    assert.deepEqual(Object.keys((Node.dump(node) as { other: object }).other), ["__proto__"]);
  }
  assert.equal(({} as { a?: number }).a, undefined);
});

test("check reads the names of the fields", () => {
  const dog: Pet = { kind: "dog", name: "Rex", nick: "R" };
  const checked = Pet.check(dog);
  assert.deepEqual(checked, dog);
  assert.notEqual(checked, dog);
  assert.deepEqual(Pet.check(Pet.parse({ kind: "dog", dogName: "Rex", nickName: "R" })), dog);
  const wrong = (type: { check(value: never, options?: object): unknown }, value: unknown, options = {}) => issues(() => type.check(value as never, options));
  // The path is the one of the JSON.
  assert.deepEqual(wrong(Dog, { kind: "dog", name: "Rex", nick: 1 }), [["nickName", "type"]]);
  assert.deepEqual(wrong(Dog, { kind: "dog" }), [["dogName", "required"]]);
  // A key of the JSON is not lost, also below a union and a list.
  const mixed = { kind: "dog", name: "Rex", nickName: "R" };
  assert.deepEqual(wrong(Pet, mixed), [["nickName", "extra"]]);
  const user = User.parse(ADA);
  assert.deepEqual(wrong(User, { ...user, pets: [dog, mixed] }), [["pets.1.nickName", "extra"]]);
  // An unknown key has the rule of the type.
  const Closed = load({ format: 1, mode: "strict", schema: "type Closed {\n x Int\n @@extra(forbid)\n}" }).type("Closed");
  assert.deepEqual(wrong(Closed, { x: 1, y: 1 }), [["y", "extra"]]);
  assert.deepEqual(Pet.check({ ...dog, other: 1 } as Pet), dog);
  // All rules run, except with `shapeOnly`.
  const cat = { kind: "cat", lives: 0 };
  assert.deepEqual(wrong(Pet, cat), [["lives", "range"]]);
  assert.deepEqual(Pet.check(cat as Pet, { shapeOnly: true }), cat);
  assert.deepEqual(Pet.check({ kind: "cat", lives: "3" } as never, { mode: "lax" }), { kind: "cat", lives: 3 });
  assert.deepEqual([dog].map(Pet.check), [dog]);
});

test("check with the name of the key that selects the member", () => {
  const { type } = load({ format: 1, mode: "strict", schema: 'type A {\n k "a" @alias("K")\n}\ntype B {\n k "b" @alias("K")\n}\ntype U = A | B' });
  const U = type<{ k: string }>("U");
  assert.deepEqual(U.check({ k: "b" }), { k: "b" });
  assert.deepEqual(issues(() => U.check({ K: "b" } as never)), [["K", "extra"]]);
  assert.deepEqual(issues(() => U.check({ k: "c" })), [["K", "discriminator"]]);
});

test("a cycle ends in the depth issue", () => {
  const node: Node = { value: 1 };
  node.next = node;
  for (const run of [() => Node.parse(node), () => Node.check(node), () => Node.dump(node), () => Node.dumpJson(node)]) assert.deepEqual(issues(run), [["", "depth"]]);
  const items: unknown[] = [];
  items.push(items);
  assert.deepEqual(issues(() => Node.parse({ value: 1, other: items })), [["", "depth"]]);
});

test("too many values end in the size issue", () => {
  const shared = new Array<null>(5_000_000).fill(null);
  // A sparse array has a large length and no items; each place of a shared child counts.
  for (const other of [new Array(4_000_000_000), [shared, shared], { a: shared, b: shared }]) {
    assert.deepEqual(issues(() => Node.parse({ value: 1, other })), [["", "size"]]);
    assert.deepEqual(issues(() => Node.dump({ value: 1, other } as unknown as Node)), [["", "size"]]);
  }
});

test("a result has a limit of issues", () => {
  const user = { ...ADA, tags: new Array<number>(1_001).fill(5) };
  const wanted = Array.from({ length: 1_000 }, (_, index) => [`tags.${index}`, "type"]);
  assert.deepEqual(issues(() => User.parse(user)), wanted);
  assert.deepEqual(issues(() => User.parseJson(JSON.stringify(user))), wanted);
});

test("the text of an error has one line for each issue", () => {
  const texts: [(string | number)[], string][] = [
    [["a", 0, "b_1"], "a[0].b_1: wrong"],
    [["a\nb: fine", "x"], '["a\\nb: fine"].x: wrong'],
    [["a", 'q"\u2028é'], 'a["q\\"\\u2028\\u00e9"]: wrong'],
    [["", "1"], '[""]["1"]: wrong'],
    [[], "wrong"],
  ];
  for (const [path, text] of texts) assert.equal(new ValidationError([{ path, code: "type", parameters: {}, message: "wrong" }]).message, text);
});

test("JSON text that cannot be read", () => {
  for (const text of ['"\ud800"', new Uint8Array([34, 255, 34]), "", new Uint8Array()]) assert.deepEqual(issues(() => User.parseJson(text)), [["", "json"]]);
  for (const value of [5, ADA, null, undefined, new ArrayBuffer(1)]) assert.throws(() => User.parseJson(value as unknown as string), TypeError);
});

test("the result of a type operator is a type of its own", () => {
  assert.deepEqual(UserPatch.parse({}), {});
  const patch: UserPatch = UserPatch.parseJson('{"note": null, "email": "no"}');
  assert.deepEqual(patch, { note: null });
  assert.deepEqual(UserPatch.dump(patch), { note: null });
  assert.deepEqual(issues(() => UserPatch.parse({ name: "", role: null })), [["name", "length"], ["role", "null_not_allowed"]]);
  assert.deepEqual(SpanPatch.parse({ low: 9 }), { low: 9n });
  assert.deepEqual(issues(() => SpanPatch.parse({ low: 9, high: 8 })), [["", "check"]]);
});

test("the extra of the settings", () => {
  const schema = "type Open {\n x Int\n @@extra(ignore)\n}\ntype Plain {\n x Int\n open Open? @optional\n}";
  const Plain = load({ format: 1, mode: "strict", extra: "forbid", schema }).type("Plain");
  assert.deepEqual(issues(() => Plain.parse({ x: 1, y: 2, open: { x: 1, y: 2 } })), [["y", "extra"]]);
  assert.deepEqual(Plain.parse({ x: 1, y: 2 }, { shapeOnly: true }), { x: 1 });
  assert.equal(JSON.stringify(Plain.jsonSchema()).includes('"additionalProperties":false'), true);
  // An older module has no `extra`.
  assert.deepEqual(load({ format: 1, mode: "strict", schema }).type("Plain").parse({ x: 1, y: 2 }), { x: 1 });
  assert.throws(() => load({ format: 1, mode: "strict", extra: "allow" as "forbid", schema }), /forbid/);
});

test("too many items give one issue", () => {
  const Few = load({ format: 1, mode: "strict", schema: "type Few {\n v Int[] @length(max: 2)\n}" }).type("Few");
  for (const count of [5, 5000]) {
    const v = new Array<string>(count).fill("a");
    assert.deepEqual(issues(() => Few.parse({ v })), [["v", "length"]]);
    assert.deepEqual(issues(() => Few.parseJson(JSON.stringify({ v }))), [["v", "length"]]);
  }
});

test("a large object with a key two times", () => {
  const keys = Array.from({ length: 100_000 }, (_, n) => `"k${n}": ${n}`).join(",\n");
  assert.equal(Object.keys(Node.parseJson(`{"value": 1, "other": {${keys}}}`).other as object).length, 100_000);
  assert.throws(
    () => Node.parseJson(`{"value": 1, "other": {${keys},\n"\\u006b0": 1}}`),
    (error: ValidationError) => {
      const [issue, ...more] = error.issues;
      assert.deepEqual([more.length, issue!.code, issue!.parameters.line, issue!.parameters.column], [0, "json", 100_001, 1]);
      return !issue!.message.includes("k0");
    },
  );
});
