/** The cases that each language runs. */

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

import { type Mode, type Type, ValidationError } from "vali";

interface Case {
  name: string;
  type: string;
  input: string;
  mode?: Mode;
  shapeOnly?: boolean;
  /** The languages whose own reader of JSON changes or refuses the input. */
  onlyText?: string[];
  output?: string;
  issues?: { path: (string | number)[]; code: string; message: string }[];
}

// This file is `dist/test/cases.test.js` of the package.
const folder = new URL("../../../cases/", import.meta.url);

for (const file of readdirSync(folder)) {
  const { cases } = JSON.parse(readFileSync(new URL(file, folder), "utf8")) as { cases: Case[] };
  const { types } = (await import(`./generated/cases/${file.replace(/json$/, "js")}`)) as { types: Record<string, Type<unknown>> };
  test(`each case of ${file} gives its JSON or its issues`, () => {
    for (const { name, type, input, mode, shapeOnly, onlyText, output, issues } of cases) {
      const target = types[type]!;
      const runs = [() => target.parseJson(input, { mode, shapeOnly })];
      if (!onlyText?.includes("js")) runs.push(() => target.parse(JSON.parse(input), { mode, shapeOnly }));
      for (const run of runs) {
        try {
          assert.deepEqual({ output: target.dumpJson(run()) }, { output }, name);
        } catch (error) {
          if (!(error instanceof ValidationError)) throw error;
          assert.deepEqual({ issues: error.issues.map(({ path, code, message }) => ({ path, code, message })) }, { issues }, name);
        }
      }
    }
  });
}
