#!/usr/bin/env node
/**
 * `npx monorm`: the `monorm` command line, the same Rust code as the standalone `monorm` binary
 * and `python -m monorm` (`crates/cli/`). See `npx monorm --help`.
 *
 * The schema file and migrations directory come from `--schema` / `--dir`, or from `monorm.toml`,
 * else `[tool.monorm]` in `pyproject.toml`, else the `"monorm"` key of `package.json`
 * (`{"schema": "schema.prisma", "migrations": "migrations"}`). The database URL comes from `--url` or `MONORM_DATABASE_URL`.
 */

import { realpathSync } from "node:fs";
import { pathToFileURL } from "node:url";

import { resolveApps } from "./apps.js";
import { registeredCommands, resolveExtensions, runtimeModules } from "./packages.js";
import "./index.js"; // loads the modules in their order
import { hasCode, migrateCommand } from "./migrations.js";
import { native } from "./native.js";

/** Runs the command line; gives the exit code. Output goes to stdout / stderr. */
export async function main(rawArgv: readonly string[]): Promise<number> {
  const addon = native();
  if (typeof addon.cli !== "function") throw new Error("CLI unavailable; the native library does not include the command line (rebuild it with the tooling feature)");
  const argv = [...rawArgv];
  if (argv[0] === "init") return addon.cli(argv); // no schema, apps or extensions exist before init
  // A `"monorm": {"commands"}` file exports `run(args after the name)`: the exit code, or `null` to leave the command to the core.
  let command: string | undefined;
  try {
    command = argv[0] === undefined ? undefined : registeredCommands()[argv[0]];
  } catch (e) {
    process.stderr.write(`error: ${e instanceof Error ? e.message : String(e)}\n`);
    return 1;
  }
  if (command !== undefined) {
    const code = await ((await import(pathToFileURL(command).href)) as { run(args: string[]): Promise<number | null> }).run(argv.slice(1));
    if (code !== null) return code;
  }
  try {
    const schema = addon.cliSchema(argv);
    for (const [name, file] of Object.entries(resolveApps(addon.cliAppPackages(argv)))) argv.push("--app", `${name}=${file}`);
    for (const [id, module] of Object.entries(runtimeModules(schema))) argv.push("--extension-module", `${id}=${module}`);
    for (const [id, manifest] of Object.entries(resolveExtensions(schema))) argv.push("--extension", `${id}=${manifest}`);
  } catch (e) {
    process.stderr.write(`error: ${e instanceof Error ? e.message : String(e)}\n`);
    return 1;
  }
  const found = addon.cliMigrateArgs(argv);
  if (found !== null) {
    const [schema, dir, url, target, allowDestructive, ops] = found;
    // a run_code script runs in TypeScript, so this migrator applies the directory; without a URL the CLI reports the usage error
    if (url && hasCode(dir!, schema!)) {
      return migrateCommand(schema!, dir!, url, target ?? null, allowDestructive === "true", ops ?? null).catch((e: unknown) => {
        process.stderr.write(`error: ${e instanceof Error ? e.message : String(e)}\n`);
        return 1;
      });
    }
  }
  return addon.cli(argv);
}

if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  main(process.argv.slice(2)).then(
    (code) => process.exit(code),
    (e: unknown) => {
      process.stderr.write(`error: ${e instanceof Error ? e.message : String(e)}\n`);
      process.exit(1);
    },
  );
}
