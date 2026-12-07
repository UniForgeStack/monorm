/** The identity of the auth app finds the user in the model that the `user_model` setting names. */

import { restoreWorkingDirectory, writeSettings } from "./project.js";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { IDENTITY, UserMethods, makePassword } from "../src/auth/index.js";
import { connect, load, Registry, useModelMethods } from "../src/index.js";

restoreWorkingDirectory();

const SCHEMA = 'model Account {\n  bio String?\n  @@inherit.extends("AbstractUser")\n}\n';

test("the identity finds the user in the model of the user_model setting", async () => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-admin-identity-"));
  writeFileSync(join(dir, "package.json"), "{}");
  writeFileSync(join(dir, "schema.prisma"), SCHEMA);
  const registry = new Registry();
  const settings = writeSettings(dir);
  const models = load(settings, { database: { provider: "sqlite" }, registry }) as unknown as Record<string, any>;
  useModelMethods(models["Account"], UserMethods);
  writeFileSync(settings, readFileSync(settings, "utf8").replace('user_model = "auth.User"', 'user_model = "main.Account"'));
  const db = await connect("sqlite://:memory:", { registry, default: false });
  try {
    await db.createTables();
    const [ann] = await models["Account"].objects.using(db).insertMany([{ username: "ann", email: "", password: makePassword("pw") }]).returning();
    await models["Role"].objects.using(db).insertMany([{ name: "editor" }]);
    const found: any = await IDENTITY.functions["identity.user"]!(db, { key: ann.id });
    assert.equal(found?.username, "ann");
    const reply: any = await IDENTITY.functions["identity.set_password"]!(db, { key: ann.id, new_password: "a-long-new-password-1" });
    assert.equal(reply.changed, true);
    const done: any = await IDENTITY.functions["identity.sso_login"]!(db, { username: "bob", roles: ["editor"] });
    assert.equal(done.created, true);
    assert.deepEqual((await models["Account"].objects.using(db).orderBy(models["Account"].username)).map((a: any) => a.username), ["ann", "bob"]);
    assert.equal((await models["AccountRole"].objects.using(db)).length, 1);
    assert.equal(await models["User"].objects.using(db).first(), null);
  } finally {
    await db.close();
    rmSync(dir, { recursive: true, force: true });
  }
});
