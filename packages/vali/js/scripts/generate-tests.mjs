// Generates a module in test/generated/ for each schema of test/schemas/ and for each file of ../cases/.
import { mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const { run } = createRequire(import.meta.url)(join(root, "prebuilt", `${process.platform}-${process.arch}`, "vali.node"));
const out = join(root, "test", "generated");
rmSync(out, { recursive: true, force: true });

const generate = (folder, name, schema, hooks, exclude = []) => {
  mkdirSync(join(out, folder), { recursive: true });
  const base = join(out, folder, name);
  writeFileSync(`${base}.vali.prisma`, schema);
  writeFileSync(`${base}.toml`, `schema = "${name}.vali.prisma"\nstd = { exclude = ${JSON.stringify(exclude)} }\n[typescript]\noutput = "${name}.ts"\nhooks = "${hooks}"\n`);
  const ran = run("vali", ["generate", "--settings", `${base}.toml`]);
  if (ran.code !== 0) throw new Error(ran.stderr);
};
const schemas = join(root, "test", "schemas");
for (const file of readdirSync(schemas)) generate(".", basename(file, ".vali.prisma"), readFileSync(join(schemas, file), "utf8"), "../hook-functions.js");
const cases = join(root, "..", "cases");
for (const file of readdirSync(cases)) {
  const { schema, exclude } = JSON.parse(readFileSync(join(cases, file), "utf8"));
  generate("cases", basename(file, ".json"), `${schema.join("\n")}\n`, "../../hook-functions.js", exclude);
}
