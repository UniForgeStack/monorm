/** The schema and settings forms that the `[database]` and `[apps]` tables replaced are errors with a message that names the new form. */

import assert from "node:assert/strict";
import { rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

import { load, Registry, SchemaError } from "../src/index.js";
import { scratch } from "./scratch.js";

const DATABASE = '[database]\nprovider = "sqlite"\n\n';
const MODEL = "model Order {\n  id BigInt @id\n}\n";

function project(t: { after(fn: () => void): void }, schema: string, settings: string): string {
  const dir = scratch("node-old-forms-");
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(join(dir, "schema.prisma"), schema);
  writeFileSync(join(dir, "part.prisma"), "");
  writeFileSync(join(dir, "monorm.toml"), settings);
  return join(dir, "monorm.toml");
}

const failsWith = (file: string, message: RegExp) => assert.throws(() => load(file, { registry: new Registry() }), (e) => e instanceof SchemaError && message.test(e.message));

test("a datasource block is an error that names the database table", (t) => {
  const file = project(t, 'datasource db {\n  provider = "sqlite"\n}\n' + MODEL, DATABASE + '[apps]\nmain = "schema.prisma"\n');
  failsWith(file, /datasource is not a schema block; put provider and the other keys under \[database\] in monorm.toml/);
});

test("the schema key of the settings is an error that names apps", (t) => {
  const file = project(t, MODEL, 'schema = "schema.prisma"\n\n' + DATABASE);
  failsWith(file, /`schema` is not a setting; list the schema file under \[apps\], e.g. main = "schema.prisma"/);
});

test("the import options prefix and managed are errors that name the apps entry", (t) => {
  for (const options of ['prefix: "x_"', "managed: false"]) {
    const file = project(t, `import "part.prisma" (${options})\n` + MODEL, DATABASE + '[apps]\nmain = "schema.prisma"\n');
    failsWith(file, /import options prefix: and managed: are gone; set `prefix` or `managed` in the \[apps\] entry/);
  }
});

test("an app import in a schema file is an error that names the apps entry", (t) => {
  const file = project(t, 'import "app:auth"\n' + MODEL, DATABASE + '[apps]\nmain = "schema.prisma"\n');
  failsWith(file, /an import only adds a part file of this app; list the app in \[apps\], e\.g\. auth = "app:auth"/);
});
