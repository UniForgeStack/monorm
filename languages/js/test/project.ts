/** A settings file for a test project: the app `main` is `schema.prisma` in `dir`, plus the installed apps. */

import { writeFileSync } from "node:fs";
import { join } from "node:path";

/** Also makes `dir` the working directory, because the admin reads `user_model` there. */
export function writeSettings(dir: string, apps: readonly string[] = ["auth", "admin"]): string {
  const entries = ['main = "schema.prisma"', ...apps.map((app) => `${app} = "app:${app}"`)];
  const file = join(dir, "monorm.toml");
  const userModel = apps.includes("auth") ? 'user_model = "auth.User"\n' : "";
  writeFileSync(file, `${userModel}[apps]\n${entries.join("\n")}\n`);
  process.chdir(dir);
  return file;
}
