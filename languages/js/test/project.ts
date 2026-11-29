/** A settings file for a test project: the app `main` is `schema.prisma` in `dir`, plus the installed apps. */

import { writeFileSync } from "node:fs";
import { join } from "node:path";

export function writeSettings(dir: string, apps: readonly string[] = ["auth", "admin"]): string {
  const entries = ['main = "schema.prisma"', ...apps.map((app) => `${app} = "app:${app}"`)];
  const file = join(dir, "monorm.toml");
  writeFileSync(file, `[apps]\n${entries.join("\n")}\n`);
  return file;
}
