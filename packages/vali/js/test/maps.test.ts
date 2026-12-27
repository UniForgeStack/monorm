import assert from "node:assert/strict";
import { test } from "node:test";

import { Decimal } from "vali";
import { Counts, Days, Dogs, Prices, Record as Shop, Tree } from "./generated/maps.js";
import { issues } from "./issues.js";

const DAY = new Date("2026-01-31T00:00:00Z");
const KEYS = ["__proto__", "constructor", "", "10", "2"];

test("a map has each function", () => {
  const prices = { b: new Decimal("1.5"), a: new Decimal(2) };
  for (const found of [Prices.parse({ b: "1.5", a: 2 }), Prices.parseJson('{"b": "1.5", "a": 2}'), Prices.dump(prices) as Prices, Prices.check(prices)]) {
    assert.deepEqual(Object.entries(found).map(([key, value]) => [key, String(value)]), [["b", "1.5"], ["a", "2"]]);
    assert.equal(Object.getPrototypeOf(found), Object.prototype);
  }
  assert.equal(Prices.dumpJson(prices), '{"b":"1.5","a":"2"}');
  assert.deepEqual(Prices["~standard"].validate({ a: "x" }).issues?.map(({ path }) => path), [["a"]]);
});

test("each text is a key", () => {
  const text = '{"__proto__":1,"constructor":1,"":1,"10":1,"2":1}';
  const counts = JSON.parse(text) as Counts;
  for (const found of [Counts.parse(counts), Counts.parseJson(text), Counts.check(counts), Counts.dump(counts) as Counts]) {
    assert.deepEqual(Object.keys(found).sort(), [...KEYS].sort());
    assert.ok(KEYS.every((key) => Object.hasOwn(found, key) && Object.getOwnPropertyDescriptor(found, key)?.value === 1));
    assert.equal(Object.getPrototypeOf(found), Object.prototype);
  }
  // JavaScript puts the keys that look like an index first.
  assert.equal(Counts.dumpJson(counts), '{"2":1,"10":1,"__proto__":1,"constructor":1,"":1}');
  const objects = Dogs.parseJson('{"__proto__": {"dogName": "Rex"}}');
  assert.equal(Object.getPrototypeOf(objects), Object.prototype);
  assert.equal(Dogs.dumpJson(objects), '{"__proto__":{"dogName":"Rex"}}');
});

test("what is not an entry", () => {
  assert.deepEqual(Counts.parse({ a: 1, b: undefined, c: null }), { a: 1, c: null });
  assert.equal(Counts.dumpJson({ a: 1, b: undefined } as unknown as Counts), '{"a":1}');
  for (const value of [new Map([["a", 1]]), new Set(["a"]), DAY, new (class A {})()]) {
    assert.deepEqual(issues(() => Counts.parse(value)), [["", "type"]]);
    assert.deepEqual(issues(() => Counts.dump(value as unknown as Counts)), [["", "type"]]);
  }
  assert.deepEqual(issues(() => Counts.parse({ "\ud800": 1 })), [["", "type"]]);
});

test("a map has the values of the language", () => {
  assert.deepEqual(Days.parse([{ a: ["2026-01-31", DAY] }, {}]), [{ a: [DAY, DAY] }, {}]);
  assert.equal(Days.dumpJson([{ a: [DAY] }]), '[{"a":["2026-01-31"]}]');
  assert.deepEqual(issues(() => Days.dumpJson([{ a: [DAY, "x"] }] as unknown as Days)), [["0.a.1", "type"]]);
  assert.deepEqual(Dogs.parse({ a: { dogName: "Rex" } }), { a: { name: "Rex" } });
  assert.deepEqual(Dogs.check({ a: { name: "Rex" } }), { a: { name: "Rex" } });
  assert.deepEqual(Dogs.dump({ a: { name: "Rex" } }), { a: { dogName: "Rex" } });
  assert.deepEqual(issues(() => Dogs.dump({ a: { name: 3 } } as unknown as Dogs)), [["a.dogName", "type"]]);
  assert.deepEqual(issues(() => Dogs.check({ a: { dogName: "Rex" } } as unknown as Dogs)), [["a.dogName", "extra"]]);
});

test("a field with a map", () => {
  const shop = Shop.parse({ dogs: { a: { dogName: "Rex" } }, big: { a: 1, b: 2n ** 60n } });
  assert.deepEqual(shop, { dogs: { a: { name: "Rex" } }, big: { a: 1n, b: 2n ** 60n } });
  assert.deepEqual(Shop.parseJson(Shop.dumpJson(shop)), shop);
  assert.notEqual(Shop.parse({ dogs: {} }).big, Shop.parse({ dogs: {} }).big);
  assert.deepEqual(issues(() => Shop.parse({ dogs: {}, deep: { a: { b: "x" } } })), [["deep.a.b", "type"]]);
});

test("the depth limit counts the maps", () => {
  const nested = (levels: number): Tree => {
    let value: Tree = { nodes: {} };
    for (let level = 2; level < levels; level += 2) value = { nodes: { a: value } };
    return value;
  };
  assert.deepEqual(Tree.parse(nested(128)), Tree.parseJson(JSON.stringify(nested(128))));
  for (const run of [() => Tree.parse(nested(130)), () => Tree.parseJson(JSON.stringify(nested(130)))]) assert.deepEqual(issues(run), [["", "depth"]]);
});

test("a large map", () => {
  const counts = Object.fromEntries(Array.from({ length: 100_000 }, (_, n) => [`k${n}`, n]));
  const text = JSON.stringify(counts);
  assert.deepEqual(Counts.parse(counts), counts);
  assert.equal(Counts.dumpJson(Counts.parseJson(text)), text);
  assert.deepEqual(issues(() => Counts.parse({ ...counts, more: "x" })), [["", "length"]]);
});
