/** The permission tables for the admin: the `store` export that `"monorm": {"adminPermissions"}` names. */

import type { Database } from "../db.js";
import type { Registry } from "../model.js";
import type { PermissionStore, RoleSeedReport, SyncReport } from "../admin-permissions.js";
import { activeModel as activeAuthModel, splitPerm, syncPermissions } from "./permissions.js";

function activeModel(name: string, registry: Registry): ReturnType<typeof activeAuthModel> {
  try {
    return activeAuthModel(name, registry);
  } catch {
    throw new Error(`the schema has no auth model ${name}: import the auth app in schema.prisma`);
  }
}

export const store: PermissionStore = {
  async sync(names: readonly string[], labels: readonly string[], database: Database, registry: Registry): Promise<SyncReport> {
    const Permission = activeModel("Permission", registry);
    const created = await syncPermissions(names, { using: database, registry });
    const rows = (await Permission.objects.using(database).filter(Permission.label.in([...labels]))) as { label: string; codename: string }[];
    const known = new Set(names);
    const stale = rows.map((r) => `${r.label}.${r.codename}`).filter((n) => !known.has(n)).sort();
    return { created, stale };
  },

  async seed(wanted: ReadonlyMap<string, readonly string[]>, database: Database, registry: Registry): Promise<RoleSeedReport> {
    const roleNames = [...wanted.keys()];
    const Role = activeModel("Role", registry);
    const Permission = activeModel("Permission", registry);
    const Through = activeModel("RolePermission", registry);
    const fetchRoles = async () =>
      new Map(((await Role.objects.using(database).filter(Role.name.in(roleNames))) as { id: unknown; name: string }[]).map((r) => [r.name, r]));
    let existing = await fetchRoles();
    const missing = roleNames.filter((n) => !existing.has(n));
    if (missing.length > 0) {
      await Role.objects.using(database).insertMany(missing.map((name) => ({ name }))).onConflict([Role.name], { update: false });
      existing = await fetchRoles();
    }
    const codes = new Set([...wanted.values()].flat());
    const labels = [...new Set([...codes].map((n) => splitPerm(n)[0]))].sort();
    const found = new Map(
      ((await Permission.objects.using(database).filter(Permission.label.in(labels))) as { id: unknown; label: string; codename: string }[]).map((p) => [`${p.label}.${p.codename}`, p]),
    );
    const absent = [...codes].filter((n) => !found.has(n)).sort();
    if (absent.length > 0) throw new Error(`the permissions [${absent.map((n) => `'${n}'`).join(", ")}] are not in the auth tables: run sync-permissions first`);
    const pairs = [...wanted].flatMap(([role, grants]) => grants.map((n) => ({ roleId: existing.get(role)!.id, permissionId: found.get(n)!.id })));
    let inserted = 0;
    if (pairs.length > 0) {
      inserted = (await Through.objects.using(database).insertMany(pairs).onConflict([Through.roleId, Through.permissionId], { update: false })) as number;
    }
    return { rolesCreated: missing, grants: inserted };
  },
};
