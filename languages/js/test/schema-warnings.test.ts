/** A plain `"..."` check warns through `process.emitWarning`; a native or `raw()` check does not. */
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { load, loads, Registry } from "../src/index.js";
import { native } from "../src/native.js";

const schema = (check: string) =>
  `model Stock {\n  id Int @id\n  qty Int\n  @@check(${check})\n}\n`;

/** The warnings of type `SchemaWarning` that `run` emits (`process` emits them on a later tick). */
async function schemaWarnings(run: () => void): Promise<Error[]> {
  const seen: Error[] = [];
  const listener = (warning: Error) => {
    if (warning.name === "SchemaWarning") seen.push(warning);
  };
  process.on("warning", listener);
  try {
    run();
    await new Promise((resolve) => setImmediate(resolve));
  } finally {
    process.off("warning", listener);
  }
  return seen;
}

test("a plain string check warns with file, line and column, and names raw()", async () => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-warning-"));
  try {
    const file = join(dir, "schema.prisma");
    writeFileSync(file, schema('"qty > 0"'));
    const seen = await schemaWarnings(() => void load(file, { database: { provider: "sqlite" }, registry: new Registry() }));
    assert.equal(seen.length, 1);
    assert.match(seen[0]?.message ?? "", /schema\.prisma:5:11: warning: .*raw\(/);
  } finally {
    rmSync(dir, { recursive: true });
  }
});

// case: schema_expressions::the_code_generator_emits_the_schema_warnings
test("generateTypescript emits the schema warnings", async () => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-warning-"));
  try {
    const file = join(dir, "schema.prisma");
    writeFileSync(file, schema('"qty > 0"'));
    const seen = await schemaWarnings(() => void native().generateTypescript(file));
    assert.equal(seen.length, 1);
    assert.match(seen[0]?.message ?? "", /schema\.prisma:5:11: warning: .*raw\(/);
  } finally {
    rmSync(dir, { recursive: true });
  }
});

test("a native or raw() check does not warn", async () => {
  const seen = await schemaWarnings(() => {
    loads(schema("qty > 0"), { database: { provider: "sqlite" }, registry: new Registry() });
    loads(schema('raw("qty > 0")'), { database: { provider: "sqlite" }, registry: new Registry() });
  });
  assert.deepEqual(seen, []);
});

// case: schema_expressions::native_adoption_survives_registry_ir_and_unrelated_snapshots
test("native adoption survives registry IR and unrelated migration snapshots", async () => {
  const { Migrations } = await import("../src/index.js");
  const dir = mkdtempSync(join(tmpdir(), "monorm-native-adoption-"));
  const registry = (check: string, extra = "") => {
    const reg = new Registry();
    loads(schema(check).replace("  qty Int", `${extra}  qty Int`), { database: { provider: "sqlite" }, registry: reg });
    return reg;
  };
  try {
    assert.ok(new Migrations(dir, registry('raw("((qty > 0))")')).make());
    const native = new Migrations(dir, registry("qty > 0"));
    assert.deepEqual(native.plan().operations, []);
    const unrelated = new Migrations(dir, registry("qty > 0", "  note String?\n"));
    const migration = unrelated.make("unrelated");
    assert.ok(migration!.upSql.includes("CHECK (((qty > 0)))"));
    assert.deepEqual(unrelated.plan().operations, []);
  } finally {
    rmSync(dir, { recursive: true });
  }
});
