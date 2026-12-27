import assert from "node:assert/strict";
import { test } from "node:test";

import { Decimal, Duration } from "vali";
import { Anonymous, Empty, Pet, Team, User } from "./generated/extra.js";
import { issues } from "./issues.js";

const KEYS = ["__proto__", "constructor", "", "10", "2"];

test("the extra keys are in the object", () => {
  const user = User.parse({ z: [1, { y: null }], fullName: "Ada", n: null });
  assert.deepEqual(user, { name: "Ada", z: [1, { y: null }], n: null });
  assert.deepEqual(Object.keys(user), ["name", "z", "n"]);
  assert.deepEqual(User.check(user), user);
  assert.deepEqual(User.dump(user), { fullName: "Ada", z: [1, { y: null }], n: null });
  assert.equal(User.dumpJson({ z: 1, name: "Ada", a: 2 }), '{"fullName":"Ada","z":1,"a":2}');
  assert.deepEqual(User.parseJson(User.dumpJson(user)), user);
});

test("each text is an extra key", () => {
  const text = '{"__proto__":1,"constructor":1,"":1,"10":1,"2":1}';
  const input = JSON.parse(text) as Empty;
  for (const found of [Empty.parse(input), Empty.parseJson(text), Empty.check(input), Empty.dump(input) as Empty]) {
    assert.deepEqual(Object.keys(found).sort(), [...KEYS].sort());
    assert.ok(KEYS.every((key) => Object.getOwnPropertyDescriptor(found, key)?.value === 1));
    assert.equal(Object.getPrototypeOf(found), Object.prototype);
  }
  // JavaScript puts the keys that look like an index first.
  assert.equal(Empty.dumpJson(input), '{"2":1,"10":1,"__proto__":1,"constructor":1,"":1}');
  const nested = Empty.parseJson('{"a": {"__proto__": {"b": 1}}}');
  assert.equal(Object.getPrototypeOf(nested["a"]), Object.prototype);
  assert.equal(Empty.dumpJson(nested), '{"a":{"__proto__":{"b":1}}}');
});

test("an extra key has a JSON value", () => {
  for (const value of [new Date(0), new Decimal(1), Duration.fromMicros(1n), 1n, new Uint8Array(1), NaN, () => 1, new Map(), [new Date(0)]]) {
    for (const run of [Empty.parse, Empty.check, Empty.dump, Empty.dumpJson]) assert.deepEqual(issues(() => run({ a: 1, b: value })), [["b", "type"]], String(value));
  }
  assert.deepEqual(Empty.parse({ a: undefined, b: 1 }), { b: 1 });
  assert.deepEqual(issues(() => Empty.parse({ "\ud800": 1 })), [["", "type"]]);
});

test("an extra key cannot have the key or the name of a field", () => {
  assert.deepEqual(issues(() => User.parse({ fullName: "Ada", name: "Bob" })), [["name", "extra"]]);
  const wrong = { name: "Ada", fullName: "Bob" };
  for (const run of [User.check, User.dump, User.dumpJson]) assert.deepEqual(issues(() => run(wrong)), [["fullName", "extra"]]);
  // The field is absent.
  assert.deepEqual(issues(() => User.dump({ fullName: "Bob" } as unknown as User)), [["fullName", "extra"]]);
  assert.deepEqual(issues(() => Team.dump({ users: [{ name: "Ada" }, wrong], byName: {} })), [["users.1.fullName", "extra"]]);
  assert.deepEqual(issues(() => Team.dump({ users: [], byName: { "a b": wrong } })), [["byName.a b.fullName", "extra"]]);
  assert.deepEqual(issues(() => Team.dump({ users: [], byName: {}, pet: { kind: "dog", name: "Rex", dogName: "Max" } })), [["pet.dogName", "extra"]]);
});

test("the extra keys of nested types", () => {
  const team = { users: [{ name: "Ada", x: 1 }], byName: { a: { name: "Bob", y: [2] } }, pet: { kind: "dog" as const, name: "Rex", z: null } };
  const wire = { users: [{ fullName: "Ada", x: 1 }], byName: { a: { fullName: "Bob", y: [2] } }, pet: { kind: "dog", dogName: "Rex", z: null } };
  assert.deepEqual(Team.dump(team), wire);
  assert.deepEqual(Team.parse(wire), team);
  assert.deepEqual(Team.parseJson(Team.dumpJson(team)), team);
  assert.deepEqual(Pet.check(team.pet), team.pet);
});

test("Omit keeps the value of the removed field", () => {
  const found = Anonymous.parse({ fullName: "Ada", at: "2026-01-31T00:00:00Z" });
  assert.deepEqual(found, { at: new Date("2026-01-31T00:00:00Z"), fullName: "Ada" });
  assert.equal(Anonymous.dumpJson(found), '{"at":"2026-01-31T00:00:00Z","fullName":"Ada"}');
});

test("the limits count the extra keys", () => {
  const nested = (levels: number) => {
    let value: unknown[] = [];
    for (let level = 2; level < levels; level += 1) value = [value];
    return { a: value };
  };
  assert.deepEqual(Empty.parse(nested(128)), nested(128));
  const shared = new Array<null>(5_000_000).fill(null);
  for (const run of [Empty.parse, Empty.dump]) {
    assert.deepEqual(issues(() => run(nested(129))), [["", "depth"]]);
    assert.deepEqual(issues(() => run({ a: shared, b: shared })), [["", "size"]]);
  }
});

test("100,000 extra keys", () => {
  const keys = Object.fromEntries(Array.from({ length: 100_000 }, (_, n) => [`k${n}`, n]));
  const text = JSON.stringify(keys);
  assert.deepEqual(Empty.parse(keys), keys);
  assert.equal(Empty.dumpJson(Empty.parseJson(text)), text);
});
