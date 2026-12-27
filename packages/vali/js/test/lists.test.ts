import assert from "node:assert/strict";
import { test } from "node:test";

import { Big, Days, Dogs, Kennel, Role, Roles, Shop, Sku, Tags } from "./generated/lists.js";
import { issues } from "./issues.js";

const DAY = new Date("2026-01-31T00:00:00Z");

test("a named type has each function", () => {
  assert.deepEqual(Tags.parse(["a"]), ["a"]);
  assert.deepEqual(Tags.parseJson('["a"]'), ["a"]);
  assert.deepEqual(Tags.dump(["a"]), ["a"]);
  assert.equal(Tags.dumpJson(["a"]), '["a"]');
  assert.deepEqual(Tags.check(["a"]), ["a"]);
  assert.deepEqual(issues(() => Tags.check(["a", "b", "c"])), [["", "length"]]);
  assert.equal(Sku.parse("ABC"), "ABC");
  assert.equal(Sku.dumpJson("ABC"), '"ABC"');
  assert.deepEqual(issues(() => Sku.parse("abc")), [["", "pattern"]]);
  assert.deepEqual(Tags.jsonSchema().schema["$defs"], { Tags: { type: "array", items: { type: "string" }, maxItems: 2 } });
  assert.deepEqual(Tags["~standard"].validate(["a"]), { value: ["a"] });
  assert.deepEqual(Tags["~standard"].validate(["a", 1]).issues?.map(({ path }) => path), [[1]]);
});

test("each level has the values of the language", () => {
  assert.deepEqual(Days.parse([["2026-01-31", null], [DAY]]), [[DAY, null], [DAY]]);
  assert.deepEqual(Days.dump([[DAY, null], []]), [[DAY, null], []]);
  assert.equal(Days.dumpJson([[DAY, null], []]), '[["2026-01-31",null],[]]');
  assert.deepEqual(Big.parse([1n, 2]), [1n, 2n]);
  assert.equal(Big.dumpJson([2n ** 60n]), "[1152921504606846976]");
  assert.deepEqual(Roles.parse(["admin"]), [Role.admin]);
  assert.deepEqual(Kennel.parse([[{ dogName: "Rex" }, null], []]), [[{ name: "Rex" }, null], []]);
  assert.deepEqual(Kennel.dump([[{ name: "Rex" }, null]]), [[{ dogName: "Rex" }, null]]);
  assert.deepEqual(Kennel.check([[{ name: "Rex" }]]), [[{ name: "Rex" }]]);
});

test("a wrong value has its place in each level", () => {
  assert.deepEqual(issues(() => Days.parse([[null], [DAY, "x"]])), [["1.1", "type"]]);
  for (const run of [Days.dump, Days.dumpJson]) {
    assert.deepEqual(issues(() => run([[DAY], ["x"]] as unknown as Days)), [["1.0", "type"]]);
    assert.deepEqual(issues(() => run([null] as unknown as Days)), [["0", "null_not_allowed"]]);
  }
  assert.deepEqual(issues(() => Dogs.dump([null, { dogName: "Rex" }] as unknown as Dogs)), [["1.dogName", "required"]]);
  assert.deepEqual(issues(() => Kennel.dumpJson({} as Kennel)), [["", "type"]]);
});

test("a field of a named type", () => {
  const shop = Shop.parse({ sku: "ABC", days: [["2026-01-31"]], big: null, roles: ["guest"], other: ["DEF"] });
  assert.deepEqual(shop, { sku: "ABC", days: [[DAY]], big: null, roles: ["guest"], kennel: [], other: ["DEF"] });
  assert.deepEqual(Shop.dump(shop), shop);
  assert.deepEqual(issues(() => Shop.parse({ ...shop, big: [1, "x"], other: ["def"] })), [["big.1", "type"], ["other.0", "pattern"]]);
});
