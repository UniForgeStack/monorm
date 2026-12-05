/** Explicit query-set maps on the native generator match CLI output. */
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { native } from "../src/native.js";

test("native generation accepts query-set maps and matches the CLI", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-native-codegen-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const schema = join(dir, "schema.prisma");
  const output = join(dir, "models.ts");
  writeFileSync(schema, "model Post {\n id Int @id\n}\n");
  const args = ["--schema", schema, "generate", "typescript", "-o", output];
  const addon = native();
  assert.equal(await addon.cli(args), 0);
  const baseline = readFileSync(output, "utf8");
  assert.equal(addon.generateTypescript(schema), baseline);
  assert.equal(addon.generateTypescript(schema, null, null), baseline);
  assert.equal(addon.generateTypescript(schema, undefined, {}), baseline);

  assert.equal(await addon.cli([...args, "--import", "../runtime.js", "--query-set", "Post=./queries.js#PostQueries"]), 0);
  const generated = addon.generateTypescript(schema, "../runtime.js", { Post: "./queries.js#PostQueries" });
  assert.equal(generated, readFileSync(output, "utf8"));
  assert.ok(generated.includes('import * as _q0 from "./queries.js";'));
  assert.ok(generated.includes("useQuerySet(Post, () => _q0.PostQueries);"));
  assert.ok(generated.includes("readonly queries: _q0.PostQueries;"));

  assert.throws(() => addon.generateTypescript(schema, null, { Missing: "./queries.js#PostQueries" }), /no model Missing/);
  assert.throws(() => addon.generateTypescript(schema, null, { Post: "app.queries:PostQueries" }), /specifier#Export/);
});

test("native generation accepts subpath imports and dollar export names", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-native-codegen-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const schema = join(dir, "schema.prisma");
  writeFileSync(schema, "model Post {\n id Int @id\n}\n");
  const generated = native().generateTypescript(schema, null, { Post: "#app/queries#$Q$" });
  assert.ok(generated.includes('import * as _q0 from "#app/queries";'));
  assert.ok(generated.includes("useQuerySet(Post, () => _q0.$Q$);"));
  assert.ok(generated.includes("readonly queries: _q0.$Q$;"));
});

test("generated declarations carry label and comment as docstrings", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-native-codegen-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const schema = join(dir, "schema.prisma");
  writeFileSync(
    schema,
    [
      "model Item {",
      "  id    Int    @id",
      '  title String @label("Headline") @comment("The \\"public\\" title")',
      '  note  String @comment("Ends a block */ and a \\\\ docstring \\"\\"\\"")',
      "  plain String",
      '  @@label("Catalog item")',
      '  @@comment("One thing for sale.")',
      "}",
      "",
    ].join("\n"),
  );
  const generated = native().generateTypescript(schema);
  assert.ok(generated.includes('  /**\n   * Headline\n   *\n   * The "public" title\n   */\n  readonly title: string;'));
  assert.ok(generated.includes("Ends a block *\\/ and a"));
  assert.ok(generated.includes(" * Catalog item\n *\n * One thing for sale.\n */\nexport interface Item "));
  assert.ok(generated.includes("  readonly plain: string;"));
  assert.ok(!generated.includes("*/\n  readonly plain"));
});

test("generated enums carry label and comment as docstrings", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-native-codegen-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const schema = join(dir, "schema.prisma");
  writeFileSync(
    schema,
    [
      "enum Grade {",
      '  fair @label("Fair play")',
      '  foul @comment("A foul.")',
      "  @@storage(text)",
      '  @@label("Verdict")',
      '  @@comment("How the match went.")',
      "}",
      "enum Rank {",
      '  low  @value(1) @label("Low */ rank") @comment("Rank one")',
      "  high @value(300)",
      "  @@storage(int)",
      "}",
      "model Match {",
      "  id Int @id",
      "  grade Grade",
      "  rank Rank",
      "}",
      "",
    ].join("\n"),
  );
  const generated = native().generateTypescript(schema);
  assert.ok(generated.includes('/**\n * Verdict\n *\n * How the match went.\n */\nexport const Grade = {\n  /**\n   * Fair play\n   */\n  fair: "fair",\n  /**\n   * A foul.\n   */\n  foul: "foul",\n} as const;'));
  assert.ok(generated.includes("export const Rank = {\n  /**\n   * Low *\\/ rank\n   *\n   * Rank one\n   */\n  low: 1,\n  high: 300,\n} as const;"));
});

test("generated nested types and relations carry labels", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-native-codegen-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const schema = join(dir, "schema.prisma");
  writeFileSync(schema, `
type Address {
  city String @label("City name")
  @@label("Postal address")
}
model Author {
  id Int @id
  home Address @label("Home address")
  books Book[] @label("Published books")
}
model Book {
  id Int @id
  author_id Int
  author Author @relation(fields: [author_id], references: [id]) @label("Written by")
}
`);
  const ts = native().generateTypescript(schema);
  assert.ok(ts.includes("Postal address\n */\nexport interface Address"));
  assert.ok(ts.includes("City name\n   */\n  readonly city: string"));
  assert.ok(ts.includes("Home address\n   */\n  readonly home: Address"));
  assert.ok(ts.includes("Published books\n   */\n  readonly books: RelatedSet"));
  assert.ok(ts.includes("Written by\n   */\n  readonly author: AuthorPath"));
});
