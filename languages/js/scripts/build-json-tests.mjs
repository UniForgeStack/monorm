// Compiles the tests of `extensions/json` into dist/. They need the validator package of this repository, which no published package names,
// so they compile apart from the package. dist/node_modules holds the link: `npm install` removes an unknown link from node_modules.
//   node scripts/build-json-tests.mjs [--noEmit]
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, rmSync, symlinkSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const validator = join(root, "..", "..", "packages", "vali", "js");
if (!existsSync(join(validator, "dist", "src", "index.js"))) {
  console.error("build the validator first: (cd packages/vali/js && npm ci && npm run build:native && npm run build)");
  process.exit(1);
}
execFileSync(process.execPath, [join(root, "node_modules", "typescript", "bin", "tsc"), "-p", join(root, "test", "json", "tsconfig.json"), ...process.argv.slice(2)], { cwd: root, stdio: "inherit" });
if (!process.argv.includes("--noEmit")) {
  const link = join(root, "dist", "node_modules", "vali");
  mkdirSync(dirname(link), { recursive: true });
  rmSync(link, { force: true });
  symlinkSync(validator, link, "junction");
}
