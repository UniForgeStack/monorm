/** The label of an app and the identity `label.Model` of its models at run time. */
import assert from "node:assert/strict";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { Registry, load } from "../src/index.js";

const PROJECT = `datasource db { provider = "sqlite" }
import "app:auth" (prefix: "auth_")
model Post { id Int @id }
`;

test("an installed app gives its models the identity label.name", (t) => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "monorm-app-labels-")));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(join(dir, "package.json"), "{}");
  const schema = join(dir, "schema.prisma");
  writeFileSync(schema, PROJECT);
  const registry = new Registry();
  const models = load(schema, { registry });
  const user = models["User"]!;
  assert.deepEqual([user._meta.name, user._meta.appLabel, user._meta.label], ["User", "auth", "auth.User"]);
  const post = models["Post"]!;
  assert.deepEqual([post._meta.name, post._meta.appLabel, post._meta.label], ["Post", "", "Post"]);
  assert.equal(registry.get("auth.User").model, user);
  assert.equal(registry.get("User").model, user);
  assert.throws(() => registry.get("blog.User"));
});
