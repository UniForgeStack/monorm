/** The cases that each language runs. */

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

import { type Mode, type Type, ValidationError } from "vali";

import type { Context } from "./hook-functions.js";

interface Case {
  name: string;
  type: string;
  input: string;
  mode?: Mode;
  shapeOnly?: boolean;
  /** The languages whose own reader of JSON changes or refuses the input. */
  onlyText?: string[];
  /** The paths of the issues that each hook gives. */
  hooks?: Context["wrong"];
  /** The hooks that run, in their order. */
  ran?: string[];
  output?: string;
  issues?: { path: (string | number)[]; code: string; message: string }[];
}

interface SchemaCase {
  name: string;
  type: string;
  output?: boolean;
  openapi?: boolean;
  target?: "draft-2020-12" | "draft-07";
  schema?: unknown;
  /** Each `[typeName, field, rule, reason]`. */
  gaps?: (string | null)[][];
  error?: string;
}

// This file is `dist/test/cases.test.js` of the package.
const folder = new URL("../../../cases/", import.meta.url);

for (const file of readdirSync(folder)) {
  const { cases, jsonSchemas = [] } = JSON.parse(readFileSync(new URL(file, folder), "utf8")) as { cases: Case[]; jsonSchemas?: SchemaCase[] };
  const { types } = (await import(`./generated/cases/${file.replace(/json$/, "js")}`)) as { types: Record<string, Type<unknown>> };
  test(`each case of ${file} gives its JSON or its issues`, () => {
    for (const { name, type, input, mode, shapeOnly, onlyText, hooks = {}, ran = [], output, issues } of cases) {
      const target = types[type]!;
      const context: Context = { wrong: hooks, ran: [] };
      const options = { mode, shapeOnly, context };
      const runs = [() => target.parseJson(input, options)];
      if (!onlyText?.includes("js")) runs.push(() => target.parse(JSON.parse(input), options));
      for (const run of runs) {
        context.ran = [];
        try {
          assert.deepEqual({ output: target.dumpJson(run()) }, { output }, name);
        } catch (error) {
          if (!(error instanceof ValidationError)) throw error;
          assert.deepEqual({ issues: error.issues.map(({ path, code, message }) => ({ path, code, message })) }, { issues }, name);
        }
        assert.deepEqual(context.ran, ran, name);
      }
    }
    for (const { name, type, output, openapi, target, schema, gaps, error } of jsonSchemas) {
      const { jsonSchema, "~standard": standard } = types[type]!;
      if (error !== undefined) {
        assert.throws(() => jsonSchema({ output, openapi, target }), { message: error }, name);
        continue;
      }
      const found = jsonSchema({ output, openapi, target });
      assert.deepEqual(found.schema, schema, name);
      if (gaps) assert.deepEqual(found.gaps.map((gap) => [gap.typeName, gap.field, gap.rule, gap.reason]), gaps, name);
      if (target && !openapi) assert.deepEqual(standard.jsonSchema[output ? "output" : "input"]({ target }), schema, name);
    }
  });
}
