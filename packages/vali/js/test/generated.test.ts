import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

// This file is `dist/test/generated.test.js`. A module finds `vali` from inside the package only.
const root = fileURLToPath(new URL("../../", import.meta.url));
const folder = mkdtempSync(join(root, "test", "generated", "run-"));
after(() => rmSync(folder, { recursive: true }));

const vali = (...args: string[]) => spawnSync(process.execPath, [join(root, "dist", "src", "cli.js"), ...args], { cwd: folder, encoding: "utf8" });
const write = (name: string, text: string) => writeFileSync(join(folder, name), text);
const read = (name: string) => readFileSync(join(folder, name), "utf8");

test("generate writes each output of the settings, and --check checks each", () => {
  write("s.vali.prisma", "type Cat {\n  lives Int\n}\n");
  write("vali.toml", 'schema = "s.vali.prisma"\n[python]\noutput = "cat.py"\n[typescript]\noutput = "cat.ts"\n');
  assert.equal(vali("generate").status, 0);
  assert.match(read("cat.py"), /class Cat/);
  assert.match(read("cat.ts"), /export const Cat/);
  assert.equal(vali("generate", "--check").status, 0);
  for (const name of ["cat.py", "cat.ts"]) {
    const text = read(name);
    write(name, "old");
    const ran = vali("generate", "--check");
    assert.equal(ran.status, 1);
    assert.ok(ran.stderr.includes(name), ran.stderr);
    write(name, text);
  }
});

test("the other commands and errors", () => {
  write("s.vali.prisma", "type Cat {\n  lives Text\n}\n");
  const ran = vali("generate");
  assert.notEqual(ran.status, 0);
  assert.match(ran.stderr, /^s\.vali\.prisma:2:\d+: /);
  write("s.vali.prisma", "type Cat {\n  lives Int\n}\n");
  assert.ok(JSON.parse(vali("json-schema", "Cat").stdout));
});

test("the examples of the README compile and run", () => {
  const readme = readFileSync(join(root, "..", "README.md"), "utf8");
  const blocks = (language: string) => [...readme.matchAll(new RegExp(`\`\`\`${language}\\n(.*?)\`\`\``, "gs"))].map((found) => found[1]!);
  const [schema] = blocks("prisma");
  const [settings] = blocks("toml");
  write("shop.vali.prisma", schema!);
  write("vali.toml", settings!.replaceAll(/output = ".*\//g, 'output = "'));
  assert.equal(vali("generate").status, 0);
  write("example.ts", blocks("ts").join("\n"));
  write("tsconfig.json", JSON.stringify({ extends: "../../../tsconfig.json", compilerOptions: { rootDir: ".", outDir: ".", types: ["node"] }, include: ["example.ts"], exclude: [] }));
  execFileSync(process.execPath, [join(root, "node_modules", "typescript", "bin", "tsc"), "-p", folder], { stdio: "pipe", encoding: "utf8" });
  execFileSync(process.execPath, [join(folder, "example.js")], { stdio: "pipe", encoding: "utf8" });
});
