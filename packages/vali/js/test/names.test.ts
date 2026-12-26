/** A type with the name of a built-in type, next to the built-in one. */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { load } from "vali";

import { Both, Rules } from "./generated/cases/names.js";

// This file is `dist/test/names.test.js` of the package.
const { exclude, cases } = JSON.parse(readFileSync(new URL("../../../cases/names.json", import.meta.url), "utf8")) as { exclude: string[]; cases: { input: string }[] };

test("the JSON Schema has both meanings", () => {
  const $defs = Both.jsonSchema().schema.$defs as Record<string, { properties: Record<string, object> }>;
  const { properties } = $defs.Both!;
  for (const name of exclude) {
    assert.deepEqual(properties[`my${name}`], { $ref: `#/$defs/${name}` });
    assert.ok(name in $defs);
    assert.ok(!("$ref" in (properties[`std${name}`] ?? {})));
  }
  assert.ok("format" in properties.stdDate! && properties.stdDate.format === "date");
});

test("a field has the value of its type", () => {
  const rules = Rules.parseJson(cases[4]!.input);
  assert.ok(rules.day instanceof Date && rules.at instanceof Date);
  assert.deepEqual(rules.days, [{ kind: "Date", year: 1 }]);
});

test("a module reads its schema with its own names", () => {
  const schema = "type Date {\n  year Int\n}\n";
  // `Later` is a name that a later version has and this one has not.
  load({ format: 1, mode: "strict", imports: ["DateTime", "Later"], schema });
  assert.throws(() => load({ format: 1, mode: "strict", schema }), /built in/);
  assert.throws(() => load({ format: 1, mode: "strict", imports: ["Date"], schema }), /built in/);
});
