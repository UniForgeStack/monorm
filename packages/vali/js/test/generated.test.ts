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

/** Compile the files in `folder`, and give the errors. */
const compile = (...include: string[]) => {
  write("tsconfig.json", JSON.stringify({ extends: "../../../tsconfig.json", compilerOptions: { rootDir: ".", outDir: ".", types: ["node"] }, include, exclude: [] }));
  return spawnSync(process.execPath, [join(root, "node_modules", "typescript", "bin", "tsc"), "-p", folder], { encoding: "utf8" }).stdout;
};

const HOOKS = `import { type GoodUserHook, User } from "./user.js";
import type { Issue } from "vali";

export const noReservedName = (name: string) => (name === "root" ? [{ path: [], code: "reserved", parameters: {}, message: "" }] : null);
export function* goodUser(user: User, context: unknown): Generator<Issue> {
  if (context === "strict" && user.name === "Ada") yield { path: ["name"], code: Object.keys(User.dump(user) as object).join(), parameters: {}, message: "" };
}
goodUser satisfies GoodUserHook;
`;

test("a module and the module of its hooks import each other, and `tsc` checks the hooks", () => {
  write("s.vali.prisma", 'type User {\n  name String @alias("n") @hook("noReservedName")\n  @@hook("goodUser")\n}\n');
  write("vali.toml", 'schema = "s.vali.prisma"\n[typescript]\noutput = "user.ts"\nhooks = "./hooks.js"\n');
  // No command reads the module of the hooks: it does not exist yet.
  for (const args of [["generate"], ["generate", "--check"], ["json-schema", "User"]]) assert.equal(vali(...args).status, 0);
  write("hooks.ts", HOOKS);
  assert.equal(compile("user.ts", "hooks.ts"), "");
  for (const first of ["user", "hooks"]) {
    write("run.mjs", `import "./${first}.js";
import assert from "node:assert/strict";
import { User } from "./user.js";
const issue = (input, options) => {
  try {
    User.parse(input, options);
  } catch (error) {
    return error.issues.map(({ path, code }) => [...path, code].join()).join(" ");
  }
};
assert.equal(issue({ n: "root" }), "n,reserved");
assert.equal(issue({ n: "Ada" }), undefined);
assert.equal(issue({ n: "Ada" }, { context: "strict" }), "n,n");
`);
    execFileSync(process.execPath, [join(folder, "run.mjs")], { stdio: "pipe" });
  }
  const alone = HOOKS.replace("goodUser satisfies GoodUserHook;\n", "");
  for (const [right, wrong] of [
    ["(name: string) =>", "(name: number) =>"],
    ["(name: string) =>", "async (name: string) =>"],
    ["context: unknown)", "context: unknown, more: string)"],
    ["const noReservedName", "const other"],
  ] as const) {
    assert.ok(alone.includes(right));
    write("hooks.ts", alone.replace(right, wrong));
    assert.match(compile("user.ts", "hooks.ts"), /user\.ts\(/, wrong);
  }
});

test("a type can have the name of a global type that the hooks use", () => {
  const schema = 'type Iterable {\n  x Int\n  @@hook("check")\n}\n';
  write("global.vali.prisma", schema);
  write("vali.toml", 'schema = "global.vali.prisma"\n[typescript]\noutput = "global.ts"\nhooks = "./check.js"\n');
  assert.equal(vali("generate").status, 0);
  write("check.ts", 'import type { CheckHook } from "./global.js";\nexport const check: CheckHook = (value) => (value.x ? [] : null);\n');
  assert.equal(compile("global.ts", "check.ts"), "");
});

test("the examples of the README compile and run", () => {
  const readme = readFileSync(join(root, "..", "README.md"), "utf8");
  const blocks = (language: string) => [...readme.matchAll(new RegExp(`\`\`\`${language}\\n(.*?)\`\`\``, "gs"))].map((found) => found[1]!);
  const [schema] = blocks("prisma");
  const [settings] = blocks("toml");
  write("shop.vali.prisma", schema!);
  write("vali.toml", settings!.replaceAll(/output = ".*\//g, 'output = "'));
  assert.equal(vali("generate").status, 0);
  const [hooks, ...others] = blocks("ts").filter((block) => block.startsWith("// src/hooks.ts\n"));
  assert.equal(others.length, 0);
  write("hooks.ts", hooks!);
  write("example.ts", blocks("ts").filter((block) => block !== hooks).join("\n"));
  assert.equal(compile("example.ts"), "");
  execFileSync(process.execPath, [join(folder, "example.js")], { stdio: "pipe", encoding: "utf8" });
});
