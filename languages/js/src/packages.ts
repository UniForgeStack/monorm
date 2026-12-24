/**
 * Finds the installed extensions. The ones bundled with `monorm` come first; then the direct dependencies
 * of the project's `package.json` whose own `package.json` has `"monorm": {"extension": "<id>"}`.
 * The manifest is `monorm-extension.toml` in the package root. Discovery reads metadata; definition imports the selected runtime modules.
 */

import { createRequire } from "node:module";
import { fileURLToPath, pathToFileURL } from "node:url";
import { moduleResolve } from "import-meta-resolve";
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

import { bundledExtensions, packageRoot } from "./builtin.js";
import { SchemaError } from "./errors.js";

const MANIFEST = "monorm-extension.toml";
const DEPENDENCY_KEYS = ["dependencies", "devDependencies", "optionalDependencies"] as const;

interface InstalledPackage { manifest: string; name: string; root: string }

type PackageJson = { monorm?: { extension?: unknown; commands?: unknown; adminPermissions?: unknown } } & Partial<Record<(typeof DEPENDENCY_KEYS)[number], Record<string, string>>>;

function readJson(file: string): PackageJson {
  try {
    return JSON.parse(readFileSync(file, "utf8")) as PackageJson;
  } catch (e) {
    throw new SchemaError(`${file}: ${e instanceof Error ? e.message : String(e)}`);
  }
}

/** The directory of the nearest `package.json` at or above `from`. */
function projectRoot(from: string): string | undefined {
  for (let dir = resolve(from); ; dir = dirname(dir)) {
    if (existsSync(join(dir, "package.json"))) return dir;
    if (dirname(dir) === dir) return undefined;
  }
}

/** The root of package `name` as Node resolves it from `from`; undefined when it is not installed. */
function installedRoot(name: string, from: string): string | undefined {
  for (let dir = from; ; dir = dirname(dir)) {
    if (existsSync(join(dir, "node_modules", name, "package.json"))) return realpathSync(join(dir, "node_modules", name));
    if (dirname(dir) === dir) return undefined;
  }
}

/**
 * The extensions bundled with `monorm`, then the installed ones that the project of `schema` depends on directly.
 * Without a schema file, the project is the one of the working directory.
 */
function discover(schema?: string): Record<string, InstalledPackage> {
  const found: Record<string, InstalledPackage> = {};
  const bundled = new Set<string>();
  for (const { id, manifest, specifier } of Object.values(bundledExtensions())) {
    found[id] = { manifest, name: specifier, root: packageRoot };
    bundled.add(id);
  }
  const root = projectRoot(schema === undefined ? process.cwd() : dirname(resolve(schema)));
  if (root === undefined) return found;
  const project = readJson(join(root, "package.json"));
  const names = new Set(DEPENDENCY_KEYS.flatMap((key) => Object.keys(project[key] ?? {})));
  for (const name of [...names].sort()) {
    const dir = installedRoot(name, root);
    if (dir === undefined) continue;
    const id = readJson(join(dir, "package.json")).monorm?.extension;
    if (id === undefined) continue;
    if (typeof id !== "string") throw new SchemaError(`${join(dir, "package.json")}: "monorm": {"extension"} is the extension id, a string`);
    const manifest = join(dir, MANIFEST);
    if (!existsSync(manifest)) throw new SchemaError(`the package \`${name}\` declares extension \`${id}\` but has no ${MANIFEST} file in ${dir}`);
    if (id in found && found[id]?.manifest !== manifest) {
      const first = `${found[id]?.manifest}${bundled.has(id) ? " (bundled with monorm)" : ""}`;
      throw new SchemaError(`extension \`${id}\` is installed twice: ${first} and ${manifest}; uninstall ${bundled.has(id) ? `the package \`${name}\`` : "one of the packages"}`);
    }
    found[id] = { manifest, name, root };
  }
  return found;
}

/** Extension ids mapped to manifest files, without importing runtime code. */
export function resolveExtensions(schema?: string): Record<string, string> {
  return Object.fromEntries(Object.entries(discover(schema)).map(([id, p]) => [id, p.manifest]));
}

/** Package directories of the extensions whose hooks the schema binds, by extension id. */
export function hookPackages(behavior: { hooks?: readonly { source: string }[]; packages?: Record<string, unknown> } | undefined, schema?: string): Record<string, string> | undefined {
  const ids = new Set((behavior?.hooks ?? []).map((h) => h.source).filter((id) => id in (behavior?.packages ?? {})));
  if (!ids.size) return undefined;
  const found = discover(schema);
  return Object.fromEntries([...ids].flatMap((id) => (found[id] === undefined ? [] : [[id, dirname(found[id].manifest)]])));
}

/** Extension ids mapped to runtime import names, without importing runtime code. */
export function runtimeModules(schema?: string): Record<string, string> {
  return Object.fromEntries(Object.entries(discover(schema)).map(([id, p]) => [id, p.name]));
}

export function importRuntime(id: string, schema?: string): Readonly<Record<string, unknown>> {
  const pkg = discover(schema)[id];
  if (pkg === undefined) throw new SchemaError(`extension ${id}: runtime package is not installed`);
  const parent = join(pkg.root, "package.json");
  // Resolve with import conditions so generated imports and synchronous loading share class identities.
  const bun = process.versions["bun"];
  // Bun applies `module-sync` from 1.5.0.
  const conditions = new Set(["node", "import", ...(bun ? ["bun"] : []), ...(bun && /^1\.[0-4]\./.test(bun) ? [] : ["module-sync"])]);
  const target = moduleResolve(pkg.name, pathToFileURL(parent), conditions);
  return createRequire(parent)(fileURLToPath(target)) as Readonly<Record<string, unknown>>;
}

/** The `"monorm"` key of the `package.json` of this package, then of each direct dependency of the working directory's project, each with its root. */
function declarations(): { root: string; monorm: NonNullable<PackageJson["monorm"]>; name: string }[] {
  const found = [{ root: packageRoot, monorm: readJson(join(packageRoot, "package.json")).monorm ?? {}, name: "monorm" }];
  const root = projectRoot(process.cwd());
  if (root === undefined) return found;
  const project = readJson(join(root, "package.json"));
  for (const name of [...new Set(DEPENDENCY_KEYS.flatMap((key) => Object.keys(project[key] ?? {})))].sort()) {
    const dir = installedRoot(name, root);
    if (dir === undefined || dir === packageRoot) continue;
    const monorm = readJson(join(dir, "package.json")).monorm;
    if (monorm !== undefined) found.push({ root: dir, monorm, name });
  }
  return found;
}

/** The commands that packages register in `"monorm": {"commands": {"<name>": "<file in the package>"}}`, by name, as the absolute file. */
export function registeredCommands(): Record<string, string> {
  const found: Record<string, { file: string; name: string }> = {};
  for (const { root, monorm, name } of declarations()) {
    if (monorm.commands === undefined) continue;
    if (typeof monorm.commands !== "object" || monorm.commands === null || Object.values(monorm.commands).some((v) => typeof v !== "string")) {
      throw new SchemaError(`${join(root, "package.json")}: "monorm": {"commands"} maps a command name to a file of the package`);
    }
    for (const [command, file] of Object.entries(monorm.commands as Record<string, string>)) {
      if (command in found && found[command]?.name !== name) throw new SchemaError(`command \`${command}\` is registered by the packages \`${found[command]?.name}\` and \`${name}\`; uninstall one of them`);
      found[command] = { file: join(root, file), name };
    }
  }
  return Object.fromEntries(Object.entries(found).map(([command, { file }]) => [command, file]));
}

/** The file that a package names in `"monorm": {"adminPermissions": "<file in the package>"}`: the provider of the admin permission store. Two providers are an error. */
export function adminPermissionsProvider(): string | undefined {
  const found = declarations().filter(({ monorm }) => typeof monorm.adminPermissions === "string");
  if (found.length > 1) throw new SchemaError(`the packages ${found.map((f) => `\`${f.name}\``).join(" and ")} both provide the permission tables; uninstall one`);
  const [only] = found;
  return only === undefined ? undefined : join(only.root, only.monorm.adminPermissions as string);
}
