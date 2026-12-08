/**
 * The Rust engine (`languages/js/native`), loaded once. Internal: use the package API.
 *
 * The package holds one addon per platform, `prebuilt/<platform>/monorm.node`, and the loader opens the one
 * of the running platform. A source checkout uses `monorm.node` next to `package.json` (`npm run build:native`).
 * `MONORM_NATIVE` names a file that replaces both.
 */

import { existsSync, readdirSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";

import { packageRoot } from "./builtin.js";
import { Decimal } from "./decimal.js";
import { fromNative, ValidationError } from "./errors.js";

/** Rows of one statement: `n` rows of `width` cells, row after row. The engine hands the
 * cells over packed; `cellsOf` (`rows.ts`) decodes them into `values`. */
export interface NativeRows {
  readonly n: number;
  readonly width: number;
  readonly packed: Buffer;
  values?: unknown[];
}

/** How rows become instances: the root model's fields first, then each
 * `select_related` object (`parent` -1: attached to the root object). */
export type NativeShape = readonly { field: number; slot: number; public: boolean }[] | null;

export interface NativeInstances {
  readonly shape?: NativeShape;
  readonly model: string;
  readonly joins: readonly { parent: number; attr: string; model: string; start: number; pk: number; filtered: boolean; unsetWhenAbsent: boolean; shape?: NativeShape }[];
  /** Labeled expressions of `load()`: the attribute and the column that holds the value. */
  readonly annotations?: readonly { name: string; pos: number }[];
}

/** `select()` rows: per item, the width of a model instance or -1 for one value. */
export interface NativeColumns {
  readonly model: string | null;
  readonly items: readonly number[];
}

export interface NativePrefetch {
  readonly attr: string;
  readonly many: boolean;
  readonly unsetWhenAbsent: boolean;
  readonly union: boolean;
  readonly matchingParents?: readonly boolean[];
  readonly keyPos: readonly number[];
  readonly childKeyPos: readonly number[];
  readonly back: string | null;
  /** The `select()` keys of the related rows (`output` is `NativeColumns`). */
  readonly names: readonly string[];
  readonly rows: NativeRows;
  readonly output: NativeInstances | NativeColumns;
  readonly children: readonly NativePrefetch[];
}

export interface NativeSelect {
  readonly rows: NativeRows;
  readonly output: NativeInstances | NativeColumns;
  readonly prefetched: readonly NativePrefetch[];
}

/** Rows a write returned (`RETURNING`). */
export interface NativeReturned {
  readonly shape?: NativeShape;
  readonly model: string;
  readonly rows: NativeRows;
}

export interface NativeTransaction {
  commit(): Promise<void>;
  rollback(): Promise<void>;
  markFailed(message: string): void;
}

export interface NativeSessionLock {
  release(trace?: NativeTrace | null): Promise<void>;
}

/** A read planned once: the SQL text and the slot map live in Rust (`prepareRead`). */
export interface NativePreparedRead {
  /** Runs the statement for these values (the `param()` values, then the scope values), in `tx` when given. */
  run(params: unknown[], tx: NativeTransaction | null, trace?: NativeTrace | null): Promise<unknown>;
  /** The statement of a call with its values inlined. */
  sql(params: unknown[]): string;
  inspect(): string;
}

/** An update or a delete planned once (`prepareWrite`). */
export interface NativePreparedWrite {
  run(params: unknown[], tx: NativeTransaction | null, allowed: readonly string[], trace: NativeTrace | null): Promise<unknown>;
  sql(params: unknown[]): string;
  inspect(): string;
}

/** An insert or `updateMany` of rows planned once (`prepareInsert`, `prepareUpdateMany`). */
export interface NativePreparedRows {
  /** `rows`: arrays aligned with the fields (`undefined`: the column's default); `params`: the `set` values, then the scope values. */
  run(rows: unknown[][], params: unknown[], tx: NativeTransaction | null, allowed: readonly string[], trace: NativeTrace | null): Promise<unknown>;
  inspect(): string;
}

export interface NativeInspector {
  prepareWrite(opJson: string, n: number, declared: (string | null)[]): NativePreparedWrite;
  /** `options`: the insert options JSON (`conflict`, `update`, `set`, `indexes`, `without_defaults`, `model_fields`, `scope`). */
  prepareInsert(model: string, fields: string[], options: string, n: number, declared: (string | null)[], returning: boolean, batchSize: number | null): NativePreparedRows;
  /** `options`: `{ filters, model_fields, without_defaults }` JSON. */
  prepareUpdateMany(model: string, fields: string[], options: string, n: number, declared: (string | null)[], returning: boolean, batchSize: number | null): NativePreparedRows;
  /** Plans a select, count or exists IR for `n` parameters (scope values included); `declared` holds a parameter's declared type (`"big_int"`, `"big_int[]"`) or null. */
  prepareRead(opJson: string, n: number, declared: (string | null)[]): NativePreparedRead;
  inspect(opJson: string, params: unknown[]): string;
  inspectInsert(model: string, fields: string[], rows: unknown[][], options: string, params: unknown[], batchSize: number | null, returning: boolean): string;
  inspectUpdateMany(model: string, fields: string[], rows: unknown[][], filtersJson: string, params: unknown[], batchSize: number | null, returning: boolean, withoutDefaults: string, modelFields?: readonly string[] | null, many?: NativeMany | null): string;
}

/** The expression rows and the `updateValues` of an `updateMany`: `[json, shapeOf, slots]`, where the JSON is
 * `{ update_values, shapes }`; row `i` has the shape `shapes[shapeOf[i]]` and the literal values `slots[i]`. */
export type NativeMany = readonly [string, readonly number[], readonly (readonly unknown[])[]];

export interface NativeSchema extends NativeInspector {
  /** The static read flags of each model, JSON `{model: {filtered, fields, related}}`. */
  readFlags(): string;
  /** The engine's default order of a read, JSON `[{field, desc, nulls}]`. */
  effectiveOrder(selectJson: string): string;
  currentFilter(selectJson: string): string;
  validateInsert(model: string, fields: string[], rows: unknown[][], allowed: readonly string[]): void;
  uniqueRowUpdate(opJson: string, params: unknown[], allowed: readonly string[]): boolean;
  sql(opJson: string, params: unknown[]): string;
  statement(opJson: string, params: unknown[]): string;
  updateManySql(
    model: string,
    fields: string[],
    rows: unknown[][],
    filtersJson: string,
    params: unknown[],
    batchSize: number | null | undefined,
    disable: string[],
    many?: NativeMany | null,
  ): string[];
  ddl(): string[];
  planMigration(dir: string, template?: string | null, online?: boolean | null, name?: string | null): string;
  makeMigration(dir: string, name?: string | null, empty?: boolean | null, online?: boolean | null, baseline?: boolean | null, template?: string | null): string | null;
  sqlmigrate(dir: string, name: string, down?: boolean | null, dialect?: string | null): string;
  squashMigration(dir: string, to: string, name?: string | null, template?: string | null): string[];
}

/** One traced statement: `start` in Unix milliseconds, `duration` in milliseconds. */
/** The histories of a project (see `migrationLayout`). */
export interface NativeMigrationLayout {
  /** The one folder of a project with no `[apps]`; throws for a call that cannot work on several histories. */
  onlyDir(what: string): string;
}

/** The work of one migration in one direction: the transaction groups to run. */
export interface NativeMigrationPlan {
  readonly name: string;
  readonly path: string;
  /** `"up"` or `"down"`. */
  readonly direction: string;
  /** The error text starts with this. */
  readonly what: string;
  /** JSON `[{atomic, items: [{first, last, entry}]}]`; `entry` is the `file:function` of a code item, null for SQL. */
  readonly groups: string;
}

export interface NativeQueryEvent {
  readonly sql: string;
  readonly start: number;
  readonly duration: number;
  readonly rows: number;
  readonly error?: string | null;
  readonly settings: Readonly<Record<string, string>>;
}

/** The resources of one schema and one admin config; it holds no connection. */
export interface NativeAdminSite {
  /** The permission names of the strategy, the access name first. */
  readonly permissions: string[];
  /** The labels of those names, the gate label first. */
  readonly labels: string[];
  /** The detail URL of a record; `keyJson` is a scalar, a list in key order or an object of key fields. Throws when the key does not fit. */
  url(resource: string, keyJson: string): string;
  /** Whether the path leads to a route with a byte body or answer (a file, an export, a custom route): the client then calls `requestRaw`. */
  isRaw(path: string): boolean;
  /** The startup warnings, for example a search field that no index serves. */
  readonly warnings: string[];
  /** The host name that Rust gave to each local function id of the config. */
  readonly handles: Record<string, string>;
  /** The normalized base path of the UI: the cookies are scoped to it. */
  readonly basePath: string;
  /** The normalized API prefix: `<basePath>/api` unless the config names one. */
  readonly prefix: string;
  /** One in-memory request; `userJson` is the JSON of the user, or null. `dispatch` runs the host calls of a `searchWith` function. */
  request(engine: NativeEngine, method: string, path: string, userJson: string | null, trace: NativeTrace | null, dispatch: NativeHostDispatch | null, body: string | null): Promise<{ status: number; body: string }>;
  /** Like `request`, with a byte body of a content type (a multipart upload) and a byte answer (a file download). */
  requestRaw(engine: NativeEngine, method: string, path: string, userJson: string | null, trace: NativeTrace | null, dispatch: NativeHostDispatch | null, contentType: string | null, data: Uint8Array | null): Promise<{ status: number; headers: string[][]; body: Uint8Array }>;
  /**
   * The served router with login, called in memory. `optionsJson` is `{"idle_timeout", "session_timeout", "origins"}`.
   * Throws when an option is wrong or the secret is missing or short. `dispatch` runs one host call.
   */
  client(engine: NativeEngine, dispatch: NativeHostDispatch, secret: string | null, optionsJson: string, trace: NativeTrace | null): NativeAdminRouter;
  /**
   * Binds the socket and serves; `settingsJson` is what `adminSettings` gave. Rejects when an admin table is absent or the socket cannot bind.
   * `secret` is `MONORM_ADMIN_SECRET`. Throws when the settings are wrong or the secret is missing or short.
   */
  serve(engine: NativeEngine, settingsJson: string, dispatch: NativeHostDispatch, secret: string | null): Promise<NativeAdminServer>;
}

/** Runs one host function: `(name, transaction or null, payload JSON, scope JSON)`; the Promise gives an envelope JSON. */
export type NativeHostDispatch = (name: string, tx: NativeTransaction | null, payload: string, scope: string) => Promise<string>;

/** The served router with login, called in memory. `headers` are `[name, value]` pairs; every `set-cookie` stays. */
export interface NativeAdminRouter {
  advanceClock(secs: number): void;
  request(method: string, path: string, headers: string[][], body: string | null, ip: string): Promise<{ status: number; headers: string[][]; body: string }>;
}

/** A running admin server. `stop` drains it: readiness answers 503, new connections stop, open requests finish. */
export interface NativeAdminServer {
  readonly address: string;
  stop(): Promise<void>;
  wait(): Promise<void>;
}

export interface NativeTrace {
  take(): NativeQueryEvent[];
}

/** The prefetched rows for parent key rows (`prefetch()`), and those parent rows. */
export interface NativePrefetched {
  readonly rows: NativeRows;
  readonly prefetched: readonly NativePrefetch[];
}

export interface NativeEngine extends NativeInspector {
  run(opJson: string, params: unknown[], tx: NativeTransaction | null, allowed?: readonly string[], trace?: NativeTrace | null): Promise<unknown>;
  prefetch(opJson: string, params: unknown[], keys: string[], rows: unknown[][], tx: NativeTransaction | null, trace?: NativeTrace | null): Promise<NativePrefetched>;
  insert(
    model: string,
    fields: string[],
    rows: unknown[][],
    conflict: string[] | null,
    update: string[] | null,
    set: string | null,
    params: unknown[],
    tx: NativeTransaction | null,
    allowed?: readonly string[],
    batchSize?: number | null,
    conflictIndexes?: readonly string[] | null,
    trace?: NativeTrace | null,
    returning?: boolean,
    scope?: string | null,
    withoutDefaults?: string | null,
    modelFields?: readonly string[] | null,
  ): Promise<unknown>;
  copyInsert(model: string, fields: string[], rows: unknown[][], tx: NativeTransaction | null, allowed?: readonly string[], trace?: NativeTrace | null): Promise<number>;
  attach(model: string, parentId: unknown, fields: string[], rows: unknown[][], tx: NativeTransaction | null, allowed?: readonly string[], trace?: NativeTrace | null): Promise<unknown>;
  attachMany(model: string, parentIds: unknown[][], fields: string[], rows: unknown[][], tx: NativeTransaction | null, allowed?: readonly string[], trace?: NativeTrace | null): Promise<unknown>;
  updateMany(
    model: string,
    fields: string[],
    rows: unknown[][],
    filtersJson: string,
    params: unknown[],
    returning: boolean,
    batchSize: number | null,
    tx: NativeTransaction | null,
    withoutDefaults: string,
    allowed?: readonly string[],
    trace?: NativeTrace | null,
    modelFields?: readonly string[] | null,
    many?: NativeMany | null,
  ): Promise<unknown>;
  begin(tx: NativeTransaction | null, isolation?: string | null, timeout?: number | null): Promise<NativeTransaction>;
  advisoryLock(key: string, name: Buffer | null, exclusive: boolean, nowait: boolean, tx: NativeTransaction, trace?: NativeTrace | null): Promise<boolean>;
  writeRuleSkips(models: string[]): string[];
  withSettings(names: string[], values: string[]): NativeEngine;
  scopeKeys(): string[];
  /** True when a hook reads the scope, so any key is valid. */
  scopeKeysOpen(): boolean;
  /** Each scope key that an object of the database reads, with the setting that carries its value. */
  publishedScopeSettings(): { key: string; setting: string }[];
  /** The setting a hard delete sets to `'on'`; empty when `[database]` names none. */
  hardDeleteSetting(): string;
  /** The setting that lists the keys an `unscoped` block opens. */
  bypassSetting(): string;
  /** True when one value opens every scope key (`scope_bypass`). */
  bypassIsValue(): boolean;
  /** The text of the bypass setting for a block that opens `open`; throws when the form cannot open only those keys. */
  bypassText(open: string[]): string;
  /** True when a scope key may hold a list of values (`scope_prefix` is set). */
  scopeListForm(): boolean;
  /** The text of a list value for a scope setting; throws when the form has no list or an item cannot be sent. */
  scopeListText(key: string, items: string[]): string;
  skippableTriggers(): string[];
  sessionLock(key: string, name: Buffer | null, exclusive: boolean, nowait: boolean, timeoutMs: number | null, trace?: NativeTrace | null): Promise<NativeSessionLock | null>;
  execute(sql: string, tx: NativeTransaction | null, trace?: NativeTrace | null): Promise<number>;
  explain(opJson: string, params: unknown[], analyze: boolean, tx: NativeTransaction | null, trace?: NativeTrace | null): Promise<string>;
  fetch(sql: string, params: unknown[], tx: NativeTransaction | null, trace?: NativeTrace | null): Promise<Record<string, unknown>[]>;
  fetchText(sql: string, tx: NativeTransaction | null): Promise<(string | null)[][]>;
  executeScript(statements: string[], tx: NativeTransaction | null): Promise<void>;
  migrationStatus(layout: NativeMigrationLayout): Promise<string>;
  migrateUp(layout: NativeMigrationLayout, target: string | null, allowDestructive: boolean, ops?: string | null): Promise<string[]>;
  migrateDown(layout: NativeMigrationLayout, steps: number, target: string | null, force: boolean, allowDestructive: boolean, opsMigration?: string | null, ops?: string | null): Promise<string[]>;
  pullSchema(extensions?: Record<string, string> | null): Promise<string>;
  migrationDrift(layout: NativeMigrationLayout, extensions?: Record<string, string> | null): Promise<string>;
  migrateBaseline(layout: NativeMigrationLayout): Promise<string>;
  migrationPlanUp(layout: NativeMigrationLayout, target: string | null, allowDestructive: boolean, ops?: string | null, extensions?: Record<string, string> | null): Promise<NativeMigrationPlan[]>;
  migrationRefresh(layout: NativeMigrationLayout, allowDestructive: boolean, extensions?: Record<string, string> | null): Promise<void>;
  migrationPlanDown(layout: NativeMigrationLayout, steps: number, target: string | null, force: boolean, allowDestructive: boolean, opsMigration?: string | null, ops?: string | null, extensions?: Record<string, string> | null): Promise<NativeMigrationPlan[]>;
  migrationBeginGroup(plan: NativeMigrationPlan, k: number, allowDestructive: boolean): Promise<NativeTransaction | null>;
  migrationRunItem(tx: NativeTransaction, plan: NativeMigrationPlan, k: number, i: number): Promise<void>;
  migrationFinishGroup(tx: NativeTransaction, plan: NativeMigrationPlan, k: number): Promise<void>;
  migrationRunOutside(plan: NativeMigrationPlan, k: number, allowDestructive: boolean): Promise<boolean>;
  migrationRecordEmpty(plan: NativeMigrationPlan): Promise<void>;
  createTables(): Promise<void>;
  dropTables(): Promise<void>;
  truncateTables(): Promise<void>;
  refresh(model: string, concurrently: boolean, tx: NativeTransaction | null): Promise<void>;
  close(): Promise<void>;
}

/** The state of an `Admin` config: it refuses a wrong option, a duplicate and an unknown key when the call comes. `statementTimeout` is in seconds. */
export interface NativeAdminConfigBuilder {
  register(model: string, keys: string[]): void;
  package(name: string, json: string): void;
  route(method: string, path: string, permission: string | null, callable: boolean): void;
  build(schema: NativeSchema, lateJson: string): NativeAdminSite;
}

/** The logical stage of one compile, with its compiled schema JSON. Hand it back to `Schema` so migrations lower from it. */
export interface NativeStaged {
  readonly ir: string;
}

interface Addon {
  /** Without `packages` the hook bindings stay unresolved: migrations and code generation need no library. */
  Schema: {
    new (schemaJson: string, packages?: Record<string, string>, staged?: NativeStaged): NativeSchema;
    /** A schema file compiled for its dialect and checked on each other one: it carries the logical form that migrations lower from. */
    fromFile(path: string, apps?: Record<string, string> | null, extensions?: Record<string, string> | null): NativeSchema;
  };
  Trace: new () => NativeTrace;
  /** The admin service (feature `admin`): throws the precise text of a wrong config. */
  adminSite(schema: NativeSchema, configJson: string): NativeAdminSite;
  AdminConfigBuilder: {
    new (optionsJson: string, statementTimeout: number, rolesJson: string, spelling?: string): NativeAdminConfigBuilder;
    /** Checks the `save` and `style` of an inline. */
    checkInline(model: string, save: string, style: string): void;
  };
  /** The `[admin]` settings of the project in `dir` as JSON; throws the text of a wrong setting. */
  adminSettings(dir: string): string;
  userModelSetting(dir: string): string | null;
  /** One admin log row on `tx` (the connection when null); answers the id. */
  adminLog(engine: NativeEngine, entryJson: string, tx: NativeTransaction | null): Promise<number>;
  /** The names that the glob `patterns` of `role` select, in the order of `names`; throws the text of a wrong pattern. */
  adminRoleGrants(patterns: string[], names: string[], role: string): string[];
  /** The parameter index of an open scope key in a statement's `scope` map. */
  OPEN_INDEX: number;
  LIST_INDEX: number;
  connect(url: string, schema: NativeSchema, maxConnections: number, disable: string[]): Promise<NativeEngine>;
  prepareSchema(schemaJson: string, contextJson?: string): string;
  nativeArtifact(): string;
  profileMetadata(): string;
  compileSchema(source: string, path?: string | null, extensions?: Record<string, string> | null, database?: string | null): string;
  compileSchemaFile(path: string, apps?: Record<string, string> | null, extensions?: Record<string, string> | null, database?: string | null): string;
  compileProjectDir(dir: string, apps?: Record<string, string> | null, extensions?: Record<string, string> | null, database?: string | null): string;
  projectPackages(dir: string): string[];
  compileSchemaStaged(source: string, path?: string | null, extensions?: Record<string, string> | null, database?: string | null): NativeStaged;
  compileSchemaFileStaged(path: string, apps?: Record<string, string> | null, extensions?: Record<string, string> | null, database?: string | null): NativeStaged;
  compileProjectDirStaged(dir: string, apps?: Record<string, string> | null, extensions?: Record<string, string> | null, database?: string | null): NativeStaged;
  generateTypescript(path: string, runtime?: string | null, querySets?: Record<string, string> | null, modelMethods?: Record<string, string> | null, apps?: Record<string, string> | null, extensions?: Record<string, string> | null): string;
  setDecimalClass(ctor: unknown): void;
  setValidationClass(ctor: unknown): void;
  /** The `password_rules` of the table `section` in the settings of the project in `dir`, as a JSON list; throws the text of a wrong setting. */
  passwordRules(dir: string, section: string): string;
  /** Runs the built-in rule entries (JSON) on a password; `attrsJson` maps a user attribute to its text. Gives the errors as JSON. */
  passwordCheck(rulesJson: string, password: string, attrsJson: string): string;
  /** The help text of each built-in rule entry, as JSON. */
  passwordHelp(rulesJson: string): string;
  /** The sha256 (hex) of the canonical text of a JSON value: keys sorted, no spaces. */
  canonicalHash(json: string): string;
  /** The difference of two JSON objects as JSON: `{key: {old, new}}`, a missing side is `null`. */
  jsonDiff(old: string, new_: string): string;
  /** Test hook: reads a `ValidationError` into the engine's typed error and throws that error; any other value is thrown as it is. */
  _testRaiseValidationError(error: unknown): void;
  /** Test hook: the engine's text of a `ValidationError`. */
  _testValidationText(error: unknown): string;
  cli(argv: string[]): Promise<number>;
  cliSchema(argv: string[]): string;
  cliAppPackages(argv: string[]): string[];
  cliMigrateArgs(argv: string[]): (string | null)[] | null;
  migrationLayout(dir: string, schema?: string | null, apps?: Record<string, string> | null, extensions?: Record<string, string> | null): NativeMigrationLayout;
  listMigrations(layout: NativeMigrationLayout): string[][];
  findMigration(layout: NativeMigrationLayout, name: string): string[];
  migrationChecksum(layout: NativeMigrationLayout, name: string): string;
}

/** The platforms of the bundled libraries: `${process.platform}-${process.arch}`, and `-musl` after a Linux key on a musl system. */
export const PLATFORMS = ["darwin-arm64", "linux-arm64", "linux-arm64-musl", "linux-x64", "linux-x64-musl", "win32-x64"] as const;

type Report = { header?: { glibcVersionRuntime?: string } } | undefined;
const nodeReport = (): Report => process.report?.getReport() as Report;

/** The platform key of this process: `linux-x64-musl` on Alpine, `linux-x64` on glibc Linux, `${process.platform}-${process.arch}` elsewhere.
 * Node's report holds no glibc version on musl; Bun has no report, so the musl loader file decides there. */
export function platformKey(platform: string = process.platform, arch: string = process.arch, report: () => Report = nodeReport): string {
  if (platform !== "linux") return `${platform}-${arch}`;
  let musl: boolean;
  try {
    const header = report()?.header;
    musl = header !== undefined ? typeof header.glibcVersionRuntime !== "string"
      : readdirSync("/lib").some((name) => name.startsWith("ld-musl-"));
  } catch { musl = false; }
  return musl ? `${platform}-${arch}-musl` : `${platform}-${arch}`;
}

/** The artifact's embedded Cargo features, rustc, target, profile and git revision. */
function buildRecord(build: unknown): boolean {
  if (typeof build !== "object" || build === null || Array.isArray(build)) return false;
  const record = build as Record<string, unknown>;
  return Array.isArray(record["features"]) && record["features"].every(f => typeof f === "string") &&
    ["rustc", "target", "profile", "revision"].every(key => typeof record[key] === "string");
}

function validate(addon: Addon): void {
  if (typeof addon.profileMetadata !== "function") throw new Error("incompatible monorm native artifact; rebuild for metadata ABI 1");
  const meta = JSON.parse(addon.profileMetadata()) as {
    abi: number; version: string; language: string; profile: string; backends: string[];
    capabilities: Record<string, boolean>; adapters: string[]; build: Record<string, unknown>;
  };
  if (typeof meta !== "object" || meta === null || Array.isArray(meta) || meta.abi !== 1 || meta.version !== "0.1.7" || meta.language !== "node" ||
      !buildRecord(meta.build) ||
      !Array.isArray(meta.backends) || meta.backends.length === 0 ||
      new Set(meta.backends).size !== meta.backends.length || meta.backends.some(b => !["postgres", "sqlite"].includes(b)) ||
      typeof meta.capabilities !== "object" || meta.capabilities === null ||
      Array.isArray(meta.capabilities) || Object.values(meta.capabilities).some(v => typeof v !== "boolean") ||
      !Array.isArray(meta.adapters) || meta.adapters.some(a => typeof a !== "string" || meta.capabilities[a] !== true) ||
      new Set(meta.adapters).size !== meta.adapters.length) {
    throw new Error("incompatible monorm native artifact; rebuild or install matching monorm 0.1.7 packages");
  }
}

/** The addon file of this platform: the bundled one, else the one a source build writes next to `package.json`. */
export function addonPath(platform = platformKey(), root = packageRoot): string {
  const candidates = [join(root, "prebuilt", platform, "monorm.node"), join(root, "monorm.node")];
  const found = candidates.find(existsSync);
  if (found !== undefined) return found;
  if (!(PLATFORMS as readonly string[]).includes(platform)) {
    throw new Error(`monorm bundles its native library for ${PLATFORMS.join(", ")}, not for ${platform}; build it from source and set MONORM_NATIVE to the file`);
  }
  throw new Error(`the native library of ${platform} is missing (${candidates[0]}); reinstall monorm, or build it from source and set MONORM_NATIVE to the file`);
}

function load(): Addon {
  const addon = createRequire(import.meta.url)(process.env["MONORM_NATIVE"] || addonPath()) as Addon;
  validate(addon);
  addon.setDecimalClass(Decimal);
  addon.setValidationClass(ValidationError);
  return addon;
}

let addon: Addon | undefined;

export function native(): Addon {
  addon ??= load();
  return addon;
}

/** Calls into the addon, turning its errors into the package's error classes. */
export function call<T>(f: () => T): T {
  try {
    return f();
  } catch (e) {
    throw fromNative(e);
  }
}

/** Awaits an addon promise, turning its errors into the package's error classes. */
export async function wait<T>(f: () => Promise<T>): Promise<T> {
  try {
    return await f();
  } catch (e) {
    throw fromNative(e);
  }
}

/** Fixed adapter set. Bind specialized methods at module/definition initialization. */
let adapters: readonly string[] | undefined;
export function nativeAdapters(): readonly string[] {
  if (adapters === undefined) {
    const meta = JSON.parse(native().profileMetadata()) as { adapters: string[]; capabilities: Record<string, boolean> };
    if (!Array.isArray(meta.adapters) || meta.adapters.some(name => meta.capabilities[name] !== true)) {
      throw new Error("native adapter/capability metadata mismatch");
    }
    adapters = Object.freeze([...meta.adapters]);
  }
  return adapters;
}
