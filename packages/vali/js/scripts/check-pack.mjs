// Installs the tarball of the package in an empty folder, then generates, compiles and runs a module there on Node and on Bun.
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const folder = mkdtempSync(join(tmpdir(), "vali-pack-"));
const run = (program, args, cwd = folder) => execFileSync(program, args, { cwd, stdio: ["ignore", "pipe", "inherit"], encoding: "utf8" });
const write = (name, text) => writeFileSync(join(folder, name), text);

try {
  run("npm", ["pack", "--pack-destination", folder], root);
  write("package.json", JSON.stringify({ private: true, type: "module" }));
  run("npm", ["install", "--no-audit", "--no-fund", "./vali-0.0.0.tgz"]);
  const installed = Object.keys(JSON.parse(run("npm", ["ls", "--json"])).dependencies);
  if (installed.join() !== "vali") throw new Error(`the folder has ${installed}`);
  write("pet.vali.prisma", 'type Pet {\n  name  String\n  price Decimal @default("1.25")\n}\n');
  write("vali.toml", 'schema = "pet.vali.prisma"\n[typescript]\noutput = "pet.ts"\n');
  write("run.ts", 'import { Decimal, ValidationError } from "vali";\nimport { Pet } from "./pet.js";\n\nconst pet: Pet = Pet.parseJson(\'{"name":"Rex"}\');\nif (!(pet.price instanceof Decimal) || Pet.dumpJson(pet) !== \'{"name":"Rex","price":"1.25"}\') throw new Error(Pet.dumpJson(pet));\ntry {\n  Pet.parse({});\n  throw new Error("no issue");\n} catch (error) {\n  if (!(error instanceof ValidationError)) throw error;\n}\n');
  const tsc = join(root, "node_modules", "typescript", "bin", "tsc");
  for (const [name, args] of [["node", ["npx", "vali"]], ["bun", ["bunx", "--bun", "vali"]]]) {
    rmSync(join(folder, "pet.ts"), { force: true });
    run(args[0], [...args.slice(1), "generate"]);
    run(args[0], [...args.slice(1), "generate", "--check"]);
    run("node", [tsc, "--strict", "--target", "es2022", "--module", "nodenext", "run.ts"]);
    run(name, ["run.js"]);
    console.log(`the tarball works on ${name}`);
  }
} finally {
  rmSync(folder, { recursive: true });
}
