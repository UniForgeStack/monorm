/**
 * Finds the schema of each installed app that `[apps]` lists as `app:<package>`.
 *
 * Build time only (`monorm generate`, `monorm migrate`): generated models embed the compiled schema.
 * The apps bundled with `monorm` need no installation. Any other app declares its schema in
 * its `package.json`: `"monorm": {"app": "./schema.prisma"}`.
 * Resolution is the one of Node (`node_modules` from the importing schema's real directory), so an
 * app that only another app depends on resolves under npm, pnpm and bun.
 */

import { existsSync, readdirSync, readFileSync, realpathSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

import { bundledApp, bundledAppNames } from "./builtin.js";
import { SchemaError } from "./errors.js";

/** The schema file of app `name` as seen from directory `from`; undefined when no such package is installed. */
function schemaOf(name: string, from: string): string | undefined {
  const own = bundledApp(name);
  if (own !== undefined) return own;
  for (let dir = from; ; dir = dirname(dir)) {
    const manifest = join(dir, "node_modules", name, "package.json");
    if (existsSync(manifest)) {
      const monorm = (JSON.parse(readFileSync(manifest, "utf8")) as { monorm?: { app?: unknown } }).monorm;
      if (typeof monorm?.app !== "string") {
        throw new SchemaError(
          `[apps] app:${name}: the \`${name}\` package declares no schema; its package.json needs "monorm": {"app": "./schema.prisma"}`,
        );
      }
      const file = resolve(dirname(manifest), monorm.app);
      if (!existsSync(file)) throw new SchemaError(`[apps] app:${name}: ${monorm.app} of \`${name}\` is not a file (${file})`);
      // the real path: a pnpm symlink would hide the app's own node_modules siblings
      return realpathSync(file);
    }
    if (dirname(dir) === dir) return undefined;
  }
}

/** The packages of the scope folder `entry` of `modules`; none when it is no folder. */
function scoped(modules: string, entry: string): string[] {
  try {
    return readdirSync(join(modules, entry)).map((n) => `${entry}/${n}`);
  } catch {
    return [];
  }
}

/** The packages that declare a schema: the bundled apps and the packages of every `node_modules` above `from` whose `package.json` has `"monorm": {"app": ...}`. */
function installedApps(from: string): string[] {
  const names = new Set(bundledAppNames());
  for (let dir = from; ; dir = dirname(dir)) {
    const modules = join(dir, "node_modules");
    if (existsSync(modules)) {
      for (const entry of readdirSync(modules)) {
        // a scope folder holds packages one level down
        for (const name of entry.startsWith("@") ? scoped(modules, entry) : [entry]) {
          const manifest = join(modules, name, "package.json");
          if (!existsSync(manifest)) continue;
          try {
            if (typeof (JSON.parse(readFileSync(manifest, "utf8")) as { monorm?: { app?: unknown } }).monorm?.app === "string") names.add(name);
          } catch {
            // a package.json that is not JSON is not an app
          }
        }
      }
    }
    if (dirname(dir) === dir) return [...names].sort();
  }
}

/** `{package: schema file}` of each installed package that `[apps]` names.
 * The name `*` stands for every installed app (`monorm admin init` looks through them for the snippet that wires an app in).
 * A package that is not installed is left out: the schema loader reports it. */
export function resolveApps(packages: readonly string[] = []): Record<string, string> {
  const apps: Record<string, string> = {};
  for (const name of packages.flatMap((p) => (p === "*" ? installedApps(process.cwd()) : [p]))) {
    const found = schemaOf(name, process.cwd());
    if (found !== undefined) apps[name] = found;
  }
  return apps;
}
