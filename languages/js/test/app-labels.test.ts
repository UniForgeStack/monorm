/** The label of an app and the identity `label.Model` of its models at run time. */
import assert from "node:assert/strict";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { Registry, connect, load } from "../src/index.js";

const PROJECT = `import "app:auth" (prefix: "auth_")
model Post { id Int @id }
`;

test("an installed app gives its models the identity label.name", (t) => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "monorm-app-labels-")));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(join(dir, "package.json"), "{}");
  const schema = join(dir, "schema.prisma");
  writeFileSync(schema, PROJECT);
  const registry = new Registry();
  const models = load(schema, { database: { provider: "sqlite" }, registry });
  const user = models["User"]!;
  assert.deepEqual([user._meta.name, user._meta.appLabel, user._meta.label], ["User", "auth", "auth.User"]);
  const post = models["Post"]!;
  assert.deepEqual([post._meta.name, post._meta.appLabel, post._meta.label], ["Post", "", "Post"]);
  assert.equal(registry.get("auth.User").model, user);
  assert.equal(registry.get("Post").model, post);
  assert.throws(() => registry.get("User"), /unknown model/);
  assert.throws(() => registry.get("blog.User"));
});

test("a labelled model reads and writes through its identity", async (t) => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "monorm-app-labels-")));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(join(dir, "package.json"), "{}");
  const schema = join(dir, "schema.prisma");
  writeFileSync(schema, PROJECT);
  const registry = new Registry();
  const models = load(schema, { database: { provider: "sqlite" }, registry }) as unknown as Record<string, any>;
  const db = await connect("sqlite://:memory:", { registry, default: false });
  try {
    await db.createTables();
    const { Role, Permission, RolePermission, Post } = models;
    await Role.objects.using(db).insertMany([{ id: 1, name: "editor" }, { id: 2, name: "viewer" }]);
    await Permission.objects.using(db).insertMany([{ id: 1, label: "blog", codename: "edit", name: "Edit" }]);
    await RolePermission.objects.using(db).insertMany([{ roleId: 1, permissionId: 1 }]);
    const rows = await Role.objects.using(db).filter(Role.name.ne("viewer")).orderBy(Role.id).all();
    assert.deepEqual(rows.map((r: any) => r.name), ["editor"]);
    const loaded = await Role.objects.using(db).load(Role.permissions).orderBy(Role.id).all();
    assert.deepEqual(loaded.map((r: any) => r.permissions.cached.map((p: any) => p.codename)), [["edit"], []]);
    assert.equal(await Post.objects.using(db).count(), 0);
  } finally {
    await db.close();
  }
});
