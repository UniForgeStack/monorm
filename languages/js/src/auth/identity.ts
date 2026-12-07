/**
 * The identity of the admin: login, the user read at a session renewal, password change and single sign-on, through the auth app.
 *
 * Pass `IDENTITY` to `new Admin(registry, { identity: IDENTITY })`. The admin never hashes or compares a password.
 */
import { randomBytes } from "node:crypto";
import type { AdminIdentity } from "../admin.js";
import type { HostFunction } from "../admin-host.js";
import type { Database, Registry } from "../index.js";
import { authenticate } from "./auth.js";
import { loadRules, type PasswordRule, validatePassword } from "./password.js";
import { native } from "../native.js";
import { activeModel } from "./permissions.js";

let loaded: { directory: string; rules: Promise<PasswordRule[]> } | undefined;

/** Loads `[auth] password_rules` once per process, so a wrong setting fails at start and a custom rule keeps its state. */
export function loadPasswordRules(): Promise<PasswordRule[]> {
  const directory = process.cwd();
  if (loaded?.directory === directory) return loaded.rules;
  const rules = loadRules(directory);
  loaded = { directory, rules };
  rules.catch(() => {
    if (loaded?.rules === rules) loaded = undefined; // a failed load is not kept
  });
  return rules;
}

let userIdentity: { directory: string; app: string; name: string } | undefined;

/** The app label and the model name of the `user_model` setting, `auth.User` when it is unset. */
function userModelIdentity(): { app: string; name: string } {
  const directory = process.cwd();
  if (userIdentity?.directory !== directory) {
    const [app = "auth", name = "User"] = (native().userModelSetting(directory) ?? "auth.User").split(".");
    userIdentity = { directory, app, name };
  }
  return userIdentity;
}

function userModel(registry: Registry): Record<string, any> {
  const { app, name } = userModelIdentity();
  return activeModel(name, registry, app);
}

async function userByKey(database: Database, key: unknown): Promise<any> {
  const User = userModel(database.registry);
  return User["objects"].using(database).filter(User["id"].eq(key)).first();
}

function userJson(user: Record<string, any>): Record<string, unknown> {
  // `password_hash` never reaches the cookie: the service keeps a keyed tag of it, so a changed password ends the session.
  return {
    password_hash: user["password"],
    key: typeof user["id"] === "bigint" ? Number(user["id"]) : user["id"],
    username: user["username"],
    display: user["username"],
    is_superuser: Boolean(user["isSuperuser"]),
    is_active: Boolean(user["isActive"]),
  };
}

async function storePassword(user: Record<string, any>, password: string): Promise<unknown> {
  const errors = await validatePassword(password, user, { rules: await loadPasswordRules() });
  if (errors.length > 0) return { changed: false, reason: errors.map((e) => e.message).join(" "), errors };
  user["setPassword"](password);
  await user["update"]({ password: user["password"] });
  return { changed: true, password_hash: user["password"] };
}

const functions: Record<string, HostFunction> = {
  async "identity.authenticate"(database, args) {
    const user = await authenticate(args.username, args.password, { using: database, registry: database.registry });
    return user === null ? null : userJson(user);
  },
  async "identity.user"(database, args) {
    const user = await userByKey(database, args.key);
    return user === null || user === undefined ? null : userJson(user);
  },
  async "identity.change_password"(database, args) {
    const user = await userByKey(database, args.key);
    if (user === null || user === undefined || !user.isActive) return { changed: false, reason: "the user cannot change the password" };
    if (!user.checkPassword(args.old_password)) return { changed: false, reason: "the old password is wrong" };
    return storePassword(user, args.new_password);
  },
  async "identity.set_password"(database, args) {
    const user = await userByKey(database, args.key);
    if (user === null || user === undefined) return { changed: false, reason: "no such user" };
    return storePassword(user, args.new_password);
  },
  /**
   * The user of a verified single sign-on login: found by username, else created, and the role membership set to the roles of the claim.
   * An inactive user is returned as it is and nothing changes. A name in `roles` that no role has grants nothing.
   * A new user gets a random unusable password marker, so only the single sign-on reaches the account.
   */
  async "identity.sso_login"(database, args) {
    const { app, name } = userModelIdentity();
    const User: Record<string, any> = activeModel(name, database.registry, app);
    const Role: Record<string, any> = activeModel("Role", database.registry);
    const Join: Record<string, any> = activeModel(`${name}Role`, database.registry, app);
    const users = User["objects"].using(database);
    const find = () => users.filter(User["username"].eq(args.username)).first();
    let user = await find();
    const created = user === null || user === undefined;
    if (created) {
      const row = { username: args.username, email: args.email ?? "", password: `!${randomBytes(32).toString("base64url")}` };
      await users.insertMany([row]).onConflict([User["username"]], { update: false });
      user = await find();
    } else if (!user.isActive) {
      return { user: userJson(user), created: false };
    }
    const names = [...new Set<string>(args.roles ?? [])];
    const wanted = new Set<unknown>(
      names.length === 0 ? [] : ((await Role["objects"].using(database).filter(Role["name"].in(names))) as { id: unknown }[]).map((r) => r.id),
    );
    const owner = `${name.toLowerCase()}Id`; // the join names its user column after the lower-case model name
    const held = Join["objects"].using(database).filter(Join[owner].eq(user.id));
    const current = new Set<unknown>(((await held) as { roleId: unknown }[]).map((j) => j.roleId));
    const drop = [...current].filter((r) => !wanted.has(r));
    const add = [...wanted].filter((r) => !current.has(r));
    if (drop.length > 0) await held.filter(Join["roleId"].in(drop)).delete();
    if (add.length > 0) await Join["objects"].using(database).insertMany(add.map((roleId) => ({ [owner]: user.id, roleId })));
    return { user: userJson(user), created };
  },
};


/** The identity provider of the auth app. `check` loads `[auth] password_rules` so that a wrong setting fails at start. */
export const IDENTITY: AdminIdentity = { functions, check: async () => void (await loadPasswordRules()) };
