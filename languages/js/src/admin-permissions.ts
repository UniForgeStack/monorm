/**
 * The permission names of an admin site in the permission tables: sync, stale names and seeded roles.
 * The admin defines the interface (`PermissionStore`) and the reports. A package provides the store through
 * `"monorm": {"adminPermissions": "<file>"}` in its `package.json`, whose `store` export implements it, so the admin names no app.
 */

import { pathToFileURL } from "node:url";

import type { Database } from "./db.js";
import type { Registry } from "./model.js";
import { adminPermissionsProvider } from "./packages.js";
import { native } from "./native.js";

/** What `Admin.syncPermissions` did. */
export interface SyncReport {
  /** Names that the call added to the permission tables. */
  readonly created: number;
  /** Names in the permission tables, under a label of this site, that the strategy no longer lists. Reported, never deleted. */
  readonly stale: readonly string[];
}

/** What `Admin.seedRoles` did. */
export interface RoleSeedReport {
  /** Names of the roles that the call created. */
  readonly rolesCreated: readonly string[];
  /** Role and permission pairs that the call added. */
  readonly grants: number;
}

/** What the admin needs from the package that owns the permission tables. A failure that the user can fix is an `Error`. */
export interface PermissionStore {
  /** Creates the names that the tables lack and reports the stale ones under `labels`. It deletes nothing. */
  sync(names: readonly string[], labels: readonly string[], database: Database, registry: Registry): Promise<SyncReport>;
  /** Creates each role of `grants` (role name to permission names) that is absent and adds the pairs that are absent. It never deletes. */
  seed(grants: ReadonlyMap<string, readonly string[]>, database: Database, registry: Registry): Promise<RoleSeedReport>;
}

async function store(): Promise<PermissionStore> {
  const file = adminPermissionsProvider();
  if (file === undefined) throw new Error('no package provides the permission tables: install one that names an "adminPermissions" file in the "monorm" key of its package.json (the package that owns them does)');
  return ((await import(pathToFileURL(file).href)) as { store: PermissionStore }).store;
}

export async function sync(names: readonly string[], labels: readonly string[], database: Database, registry: Registry): Promise<SyncReport> {
  return (await store()).sync(names, labels, database, registry);
}

/** Expands the patterns of each role against `names`, then lets the store write them. A second run changes nothing. */
export async function seed(
  roles: Readonly<Record<string, readonly string[]>>,
  names: readonly string[],
  database: Database,
  registry: Registry,
): Promise<RoleSeedReport> {
  const roleNames = Object.keys(roles);
  if (roleNames.length === 0) return { rolesCreated: [], grants: 0 };
  const wanted = new Map(roleNames.map((role) => [role, native().adminRoleGrants([...roles[role]!], [...names], role)]));
  return (await store()).seed(wanted, database, registry);
}
