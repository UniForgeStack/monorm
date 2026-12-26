import assert from "node:assert/strict";
import { test } from "node:test";

import { Ajv2020 } from "ajv/dist/2020.js";

import { Note } from "./generated/descriptions.js";

test("a hostile description stays one text", () => {
  const defs = Note.jsonSchema().schema["$defs"] as { [name: string]: { description?: string; properties?: { [name: string]: { description?: string } } } };
  assert.equal(defs["Note"]?.description, 'A text with """ three quotes and */ the end of a comment.\nIt ends with a quote: "');
  assert.equal(defs["Note"]?.properties?.["path"]?.description, "It ends with a backslash \\");
  assert.equal(defs["Note"]?.properties?.["code"]?.description, "*/ export const x = 1; /* \\u0041 \\N{DASH}");
  assert.equal(defs["Color"]?.description, "It ends with a backslash \\");
  assert.equal(defs["Mood"]?.description, '""" */ \\');
});

test("a JSON Schema with descriptions passes the meta-schema", () => {
  const ajv = new Ajv2020({ strict: true });
  ajv.addFormat("uuid", true);
  for (const output of [false, true]) {
    const { schema } = Note.jsonSchema({ output });
    assert.ok(ajv.validateSchema(schema), JSON.stringify(ajv.errors));
    ajv.compile(schema);
    ajv.removeSchema();
  }
});
