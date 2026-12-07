/** The built-in resources of the admin on the auth tables: roles, permissions, role membership and the read-only audit log. */

import { restoreWorkingDirectory, writeSettings } from "./project.js";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { Admin } from "../src/admin.js";
import { UserMethods, UserQueries, makePassword } from "../src/auth/index.js";
import { connect, load, Registry, useModelMethods, useQuerySet, type Database } from "../src/index.js";

restoreWorkingDirectory();

const PG_URL = process.env["ORM_TEST_DATABASE_URL"] ?? "postgres://postgres:postgres@localhost/orm_test";
const PROVIDERS = ["sqlite", "postgres"] as const;
const API = "/admin/api";
const SU = { is_superuser: true };

type Loose = any;
interface World {
  readonly site: Admin;
  readonly db: Database;
  readonly models: Record<string, Loose>;
}

async function world(provider: (typeof PROVIDERS)[number], run: (w: World) => Promise<void>): Promise<void> {
  const dir = mkdtempSync(join(tmpdir(), "monorm-admin-builtins-"));
  writeFileSync(join(dir, "package.json"), "{}");
  writeFileSync(
    join(dir, "schema.prisma"),
    ``,
  );
  const registry = new Registry();
  const models = load(writeSettings(dir), { database: { provider: provider }, registry }) as unknown as Record<string, Loose>;
  useModelMethods(models["User"], UserMethods);
  useQuerySet(models["User"], UserQueries);
  let db: Database;
  try {
    db = await connect(provider === "sqlite" ? "sqlite://:memory:" : PG_URL, { registry, default: false });
  } catch (error) {
    rmSync(dir, { recursive: true, force: true });
    if (process.env["ORM_TEST_DATABASE_URL"] !== undefined) throw error;
    return;
  }
  try {
    await db.dropTables();
    await db.createTables();
    await models["User"].objects.using(db).insertMany([{ username: "ann", email: "ann@example.com", password: makePassword("pw") }]);
    await models["Role"].objects.using(db).insertMany([{ name: "editor" }]);
    const site = new Admin(registry);
    site.register(models["User"], { fieldRoles: { password: "password" } });
    await site.syncPermissions(db);
    // A permission that no admin option names must not reach the role form.
    await models["Permission"].objects.using(db).insertMany([{ label: "other", codename: "x", name: "Can x" }]);
    await run({ site, db, models });
  } finally {
    await db.dropTables();
    await db.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

for (const provider of PROVIDERS) {
  test(`the built-in resources are listed without any registration (${provider})`, () => world(provider, async ({ site, db }) => {
    const body = (await site.testClient(db, { user: SU }).get(`${API}/resources`)).json();
    assert.deepEqual(body.resources.map((r: Loose) => r.name), ["auth.User", "admin.AdminLogEntry", "auth.Permission", "auth.Role", "auth.UserRole"]);
  }));

  test(`the role form offers only the permission names of the site (${provider})`, () => world(provider, async ({ site, db }) => {
    const items = (await site.testClient(db, { user: SU }).get(`${API}/autocomplete/auth.Role/permissions?limit=50`)).json().items;
    const labels = items.map((i: Loose) => i.label);
    assert.equal(labels.length, site.permissions.length);
    assert.ok(!labels.includes("Can x"));
    assert.ok(labels.includes("Can read role"));
  }));

  test(`the audit log is read-only even for a superuser (${provider})`, () => world(provider, async ({ site, db }) => {
    const client = site.testClient(db, { user: SU });
    assert.equal((await client.get(`${API}/resources/admin.AdminLogEntry`)).status, 200);
    for (const reply of [
      await client.post(`${API}/resources/admin.AdminLogEntry`, { json: { set: { action: "login" } } }),
      await client.patch(`${API}/resources/admin.AdminLogEntry/1`, { json: { set: { action: "x" } } }),
      await client.delete(`${API}/resources/admin.AdminLogEntry/1`),
    ]) {
      assert.equal(reply.status, 403, reply.text);
    }
  }));

  test(`the role membership of a user is a resource (${provider})`, () => world(provider, async ({ site, db, models }) => {
    const client = site.testClient(db, { user: SU });
    const user = await models["User"].objects.using(db).filter(models["User"].username.eq("ann")).first();
    const role = await models["Role"].objects.using(db).filter(models["Role"].name.eq("editor")).first();
    const made = await client.post(`${API}/resources/auth.UserRole`, { json: { set: { user_id: user.id, role_id: role.id } } });
    assert.equal(made.status, 201, made.text);
    const listed = (await client.get(`${API}/resources/auth.UserRole`)).json();
    const names = listed.columns.map((c: Loose) => c.label);
    const rows = listed.rows.map((row: unknown[]) => Object.fromEntries(names.map((n: string, i: number) => [n, row[i]])));
    assert.deepEqual(rows.map((r: Loose) => [r.user_id, r.role_id]), [[Number(user.id), Number(role.id)]]);
  }));
}

for (const provider of PROVIDERS) {
  test(`the user page never shows, lists or accepts the password hash (${provider})`, () => world(provider, async ({ site, db, models }) => {
    const client = site.testClient(db, { user: SU });
    const user = await models["User"].objects.using(db).filter(models["User"].username.eq("ann")).first();
    const hashText = String(user.password);
    assert.ok(hashText.length > 0);
    const meta = (await client.get(`${API}/resources`)).text;
    assert.ok(!meta.replaceAll("set_password", "").includes("password"));
    for (const uri of [`${API}/resources/auth.User`, `${API}/resources/auth.User/${user.id}`]) {
      const reply = await client.get(uri);
      assert.equal(reply.status, 200, reply.text);
      assert.ok(reply.text.includes("ann") && !reply.text.includes("password") && !reply.text.includes(hashText));
    }
    const refused = await client.patch(`${API}/resources/auth.User/${user.id}`, { json: { set: { password: "x" }, loaded: { username: "ann" } } });
    assert.ok([400, 422].includes(refused.status) && refused.text.includes("This field cannot be written."), refused.text);
    assert.equal((await models["User"].objects.using(db).filter(models["User"].id.eq(user.id)).first()).password, hashText);
    // No form carries the hash a new user needs, so the user page cannot create.
    assert.equal((await client.post(`${API}/resources/auth.User`, { json: { set: { username: "bob" } } })).status, 403);
  }));
}

for (const provider of PROVIDERS) {
  test(`a request that searches, sorts or filters by the password hash never reaches it (${provider})`, () => world(provider, async ({ site, db, models }) => {
    const client = site.testClient(db, { user: SU });
    const user = await models["User"].objects.using(db).filter(models["User"].username.eq("ann")).first();
    const hashText = String(user.password);
    for (const query of ["sort=password", "sort=-password", `f.password=${hashText}`, "f.password:contains=pbkdf2", `q=${hashText}`]) {
      const reply = await client.get(`${API}/resources/auth.User?${query}`);
      assert.ok(!reply.text.includes(hashText), `${query}: ${reply.text}`);
      assert.ok([400, 422].includes(reply.status) || !reply.text.includes("ann"), `${query}: ${reply.status} ${reply.text}`);
    }
    const exported = await client.get(`${API}/export/auth.User`);
    assert.equal(exported.status, 200, exported.text);
    assert.ok(exported.text.includes("ann") && !exported.text.replaceAll("set_password", "").includes("password") && !exported.text.includes(hashText));
  }));
}

for (const provider of PROVIDERS) {
  test(`a user page without the password mark shows the hash and a secret role shows a star (${provider})`, () => world(provider, async ({ site, db, models }) => {
    const registry = (site as unknown as { registry: Registry }).registry;
    const user = await models["User"].objects.using(db).filter(models["User"].username.eq("ann")).first();
    const hashText = String(user.password);
    const plain = new Admin(registry);
    plain.register(models["User"]);
    assert.ok((await plain.testClient(db, { user: SU }).get(`${API}/resources/auth.User/${user.id}`)).text.includes(hashText));
    const starred = new Admin(registry);
    starred.register(models["User"], { fieldRoles: { password: "secret" }, list: { columns: ["username", "password"] } });
    for (const uri of [`${API}/resources/auth.User`, `${API}/resources/auth.User/${user.id}`]) {
      const reply = await starred.testClient(db, { user: SU }).get(uri);
      assert.ok(reply.status === 200 && reply.text.includes('"*"') && !reply.text.includes(hashText), reply.text);
    }
    const bad = new Admin(registry);
    bad.register(models["User"], { fieldRoles: { password: "hidden" } });
    assert.throws(() => bad.testClient(db, { user: SU }));
  }));
}

for (const provider of PROVIDERS) {
  test(`without the user model setting there are no role or permission pages (${provider})`, () => world(provider, async ({ site, db }) => {
    const before = process.cwd();
    const empty = mkdtempSync(join(tmpdir(), "monorm-admin-empty-"));
    try {
      process.chdir(empty);
      const body = (await site.testClient(db, { user: SU }).get(`${API}/resources`)).json();
      assert.deepEqual(body.resources.map((r: Loose) => r.name), ["auth.User", "admin.AdminLogEntry"]);
    } finally {
      process.chdir(before);
      rmSync(empty, { recursive: true, force: true });
    }
  }));

  test(`a user model that is no model of the schema is a config error (${provider})`, () => world(provider, async ({ site, db }) => {
    const file = join(process.cwd(), "monorm.toml");
    writeFileSync(file, readFileSync(file, "utf8").replace('"auth.User"', '"auth.Nobody"'));
    assert.throws(() => site.testClient(db, { user: SU }), /user_model.*auth\.Nobody/);
  }));
}
