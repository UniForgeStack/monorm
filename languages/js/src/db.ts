/** Connections and transactions. */

import { AsyncLocalStorage } from "node:async_hooks";

import { DatabaseError, LockNotAvailable, NotConnected, QueryError, TransactionAborted, TransactionRequired } from "./errors.js";
import type { IR } from "./expr.js";
import { registry as defaultRegistry, type ModelMeta, type Registry } from "./model.js";
import { call, native, wait, type NativeEngine, type NativePreparedRead, type NativeTrace, type NativeTransaction } from "./native.js";
import { allowedWrites } from "./protection.js";
import { active as debugging, capture, record, writeKey } from "./debug.js";

let defaultDb: Database | undefined;

// Native marks carry text; retain application exceptions without keeping ended
// transactions alive, and replace only the matching text cause.
const failures = new WeakMap<NativeTransaction, { message: string; cause: unknown }>();
/** @internal Restores the original exception behind a native failed mark. */
export async function restoreCause<T>(pending: Promise<T>, tx: NativeTransaction | null): Promise<T> {
  try {
    return await pending;
  } catch (error) {
    const failure = tx === null ? undefined : failures.get(tx);
    if (failure && error instanceof TransactionAborted && error.cause instanceof DatabaseError
      && error.cause.constructor === DatabaseError && error.cause.message === failure.message) {
      error.cause = failure.cause;
    }
    throw error;
  }
}

/** For each database (its root) with an open transaction in the current async context: the innermost one. */
const current = new AsyncLocalStorage<ReadonlyMap<Database, NativeTransaction>>();
/** The `scope.<name>` values of default filters. */
const SETTINGS_ENGINES_MAX = 1024;
const scopeValues = new AsyncLocalStorage<Readonly<Record<string, unknown>>>();
/** For each open database: the scope keys its schema reads or writes. `scope()` accepts these only. */
const declared = new Map<Database, ReadonlySet<string> | null>(); // null: a hook reads the scope, so any key is valid
/** The databases whose bypass is one value for all keys (`scope_bypass`). */
const valueBypass = new Set<Database>();
/** The databases whose datasource sets `scope_prefix`: a scope key may hold a list of values. */
const listForm = new Set<Database>();
/** The scope keys that `unscoped()` opens in this async context. */
const openKeys = new AsyncLocalStorage<ReadonlySet<string>>();
/** The extensions whose triggers `skipTriggers()` skips in this async context. */
const skipped = new AsyncLocalStorage<ReadonlySet<string>>();
/** For each open database: the extensions that declare a skippable trigger. */
const skippable = new Map<Database, ReadonlySet<string>>();
/** @internal The value of an open key in a scope record: no value, no filter, no fill, no check. */
export const OPEN = Symbol("open");
/** For each database with an open transaction: the onCommit callbacks of the innermost one. */
const callbacks = new AsyncLocalStorage<ReadonlyMap<Database, (() => unknown)[]>>();
/** The callback lists of transactions that committed or rolled back: a call started in the
 * transaction can still see its list after that. */
const ended = new WeakSet<(() => unknown)[]>();
/** Set while a query hook runs: the statements it sends give no event. */
const inHook = new AsyncLocalStorage<true>();
/** @internal Set by `isolated()` in rollback mode (`monorm/testing`): one outer transaction holds the test. */
export const isolatedBlock = new AsyncLocalStorage<true>();
const SIBLING_SAVEPOINTS = "concurrent nested transactions share one connection";
const ISOLATED_HINT =
  '; the test runs inside isolated() (mode "rollback"), which holds one transaction: ' +
  'use isolated(fn, { mode: "truncate" }) for a test that runs transactions in parallel';

/** The isolation levels of {@link TransactionOptions.isolation}. */
export type Isolation = "read_committed" | "repeatable_read" | "serializable";

export interface TransactionOptions {
  /** With `false`, a nested call joins the enclosing transaction with no savepoint. */
  readonly savepoint?: boolean;
  /** The isolation level of an outermost transaction. SQLite accepts every level and runs it as serializable. */
  readonly isolation?: Isolation;
  /** Seconds, finite and above zero: one deadline for the whole transaction. */
  readonly timeout?: number;
}

/** Rejects a bad option before any SQL; the engine checks the values themselves. */
function checkTransactionOptions(options: TransactionOptions, nested: boolean): void {
  const { isolation, timeout } = options;
  if (nested && (isolation != null || timeout != null)) {
    throw new QueryError("a nested transaction() takes no isolation or timeout; it uses those of the outermost transaction");
  }
  if (isolation != null && typeof isolation !== "string") {
    throw new QueryError(`transaction isolation must be a string, got ${typeof isolation}`);
  }
  if (timeout != null && typeof timeout !== "number") {
    throw new QueryError(`transaction timeout must be a number of seconds, got ${typeof timeout}`);
  }
}

export interface LockOptions {
  /** A shared lock (any number of shared holders, but no exclusive one). */
  readonly exclusive?: boolean;
  /** Give `false` instead of waiting when the lock is held. */
  readonly nowait?: boolean;
  readonly session?: false;
}

/** One statement the database ran, given to the hooks of {@link Database.onQuery}. */
export interface QueryEvent {
  /** The SQL with its parameter placeholders: the statement shape, without values. */
  readonly sql: string;
  /** When the statement started, in Unix milliseconds (`Date.now()`). */
  readonly start: number;
  /** How long it ran, in milliseconds. */
  readonly duration: number;
  /** Rows returned, or rows affected by a statement that returns no rows. */
  readonly rows: number;
  /** The database's error message when the statement failed, or `"cancelled"` when the call
   * ended before the statement did. */
  readonly error: string | null;
  /** True for SQL the caller wrote as a string with no parameters ({@link Database.execute}): it
   * can hold literal values. ORM-built SQL and {@link Database.fetch} are `false`. */
  readonly raw: boolean;
  /** The settings in force for the statement, such as `scope.shop` and `monorm.bypass` (the default names). */
  readonly settings: Readonly<Record<string, string>>;
}

/** @internal What an engine call tells the tracer: the parts of a write's N+1 key, and whether its SQL is raw. */
export interface CallInfo {
  readonly key?: readonly unknown[];
  readonly raw?: boolean;
}

export interface SessionLockOptions {
  /** Hold the lock while the function runs, on a connection of its own, outside any
   * transaction. */
  readonly session: true;
  /** A shared lock (any number of shared holders, but no exclusive one). */
  readonly exclusive?: boolean;
  /** Throw `LockNotAvailable` at once when the lock is held. */
  readonly nowait?: boolean;
  /** Seconds to wait before `LockNotAvailable` (no limit when absent or `Infinity`). */
  readonly timeout?: number;
}

/** Postgres `lock_timeout` takes at most 2^31 - 1 ms. */
const MAX_TIMEOUT = 2147483.647;

/** Statements a replica may answer (the IR starts with its `op`). */
const READ = /^\{"op":"(select|count|exists|compound)"/;
const HARD = /^\{"op":"delete".*"hard":true/s;

/** Sets `errors` as the `cause` of `error`, unless there are none or it has a cause. */
function causedBy(error: unknown, errors: readonly unknown[]): void {
  if (errors.length && error instanceof Error && error.cause === undefined) {
    error.cause = errors.length === 1 ? errors[0] : new AggregateError(errors);
  }
}

/**
 * @internal Runs `fn` with `tx` as the current transaction of `db`; does not end it.
 * Gives the `onCommit` callbacks registered in `fn`, for the caller to run after it commits.
 */
export async function inTransaction(db: Database, tx: NativeTransaction, fn: () => Promise<unknown>): Promise<(() => unknown)[]> {
  const mine: (() => unknown)[] = [];
  const scoped = new Map(callbacks.getStore() ?? []).set(db.root, mine);
  const txs = new Map(current.getStore() ?? []).set(db.root, tx);
  try {
    await current.run(txs, async () => await callbacks.run(scoped, async () => await fn()));
  } finally {
    ended.add(mine);
  }
  return mine;
}

/** The callback list of a `bindRequest` block: a callback pushed to it throws. */
function noCommitWork(): (() => unknown)[] {
  const list: (() => unknown)[] = [];
  list.push = (...fns) => {
    if (fns.length > 0) {
      throw new TransactionRequired("onCommit() in a bindRequest() block: the commit happens outside Node; do the work after it");
    }
    return 0;
  };
  return list;
}

/** A connection pool. Created by {@link connect}. */
export class Database {
  /** Hooks live on the root: `primary` views share them. */
  readonly #hooks = new Map<object, (event: QueryEvent) => unknown>();
  private turn = 0;
  /** @internal Engines with settings, by base engine and setting values; shared by the views of a root. */
  readonly settingsEngines = new Map<NativeEngine, Map<string, NativeEngine>>();
  /** @internal The scope keys that a policy or trigger of the database reads, each with its setting name. */
  published: readonly { key: string; setting: string }[] = [];
  /** @internal The setting that lists the keys an `unscoped` block opens. */
  bypassSetting = "";
  /** @internal The datasource's `hard_delete_setting`; empty when it has none. */
  hardDeleteSetting = "";
  /** @internal The database a `primary` view belongs to: they share transactions and callbacks. */
  root: Database = this;

  /** @internal */
  constructor(
    private readonly base: NativeEngine,
    readonly url: string,
    readonly registry: Registry,
    private readonly replicas: readonly NativeEngine[] = [],
    /** @internal `connect(url, { allowUnfilteredWrites: true })`: `update()` and `delete()` take a query set with no filter. */
    readonly allowUnfilteredWrites: boolean = false,
  ) {}

  /**
   * Calls `hook(event)` after each statement this database runs (prefetch queries and
   * `updateMany` batches included), also when it fails or the call ends before it does.
   * Gives a function that removes the hook.
   *
   * The hook runs in the async context that sent the query, after the ORM call ends, so
   * `AsyncLocalStorage` values (a current span, a request id) are those of the caller.
   * The ORM awaits a hook that returns a promise. A statement that a hook sends gives no
   * event.
   *
   * Every hook gets every event. A hook error never replaces the error of the call: when
   * the call failed, its own error rejects, and the hook errors become its `cause` (an
   * `AggregateError` for several) unless it has one. When the call succeeded, the first
   * hook error rejects it, and the others are its `cause`.
   */
  onQuery(hook: (event: QueryEvent) => unknown): () => void {
    const key = {};
    this.root.#hooks.set(key, hook);
    return () => {
      this.root.#hooks.delete(key);
    };
  }

  /** @internal Runs an engine call in the current transaction; traced when a hook or an
   * N+1 scope listens. */
  send<T>(start: (tx: NativeTransaction | null, trace: NativeTrace | null) => Promise<T>, call: CallInfo = {}): Promise<T> {
    const tx = this.tx();
    if (inHook.getStore() || (!this.root.#hooks.size && !debugging())) return restoreCause(wait(() => start(tx, null)), tx);
    const trace = new (native().Trace)();
    return this.#observe(trace, capture(), restoreCause(wait(() => start(tx, trace)), tx), call);
  }

  async #observe<T>(trace: NativeTrace, origin: ReturnType<typeof capture>, pending: Promise<T>, call: CallInfo): Promise<T> {
    let result: T;
    try {
      result = await pending;
    } catch (error) {
      await this.#report(trace, origin, { error }, call);
      throw error;
    }
    await this.#report(trace, origin, null, call);
    return result;
  }

  /** Gives the events of a call to the N+1 finder and to every hook. `failed` is the error of
   * the call: it stays, and the hook errors become its `cause`. Throws the first hook error
   * when the call did not fail. */
  async #report(trace: NativeTrace, origin: ReturnType<typeof capture>, failed: { readonly error: unknown } | null, call: CallInfo): Promise<void> {
    const events: QueryEvent[] = trace.take().map((e) => ({ ...e, error: e.error ?? null, raw: call.raw === true }));
    if (origin) {
      // A write counts by its call, a read by its SQL shape; each key once per engine call.
      const callKey = call.key ? writeKey(call.key) : null;
      const seen = new Set<string>();
      for (const e of events) {
        const key = callKey ?? e.sql;
        if (seen.has(key)) continue;
        seen.add(key);
        record(key, e.sql, origin);
      }
    }
    const errors: unknown[] = [];
    for (const hook of [...this.root.#hooks.values()]) {
      for (const e of events) {
        try {
          await inHook.run(true, async () => await hook(e));
        } catch (error) {
          errors.push(error);
        }
      }
    }
    if (failed) return causedBy(failed.error, errors);
    const [first, ...rest] = errors;
    if (errors.length) {
      causedBy(first, rest);
      throw first;
    }
  }

  /** @internal The primary's engine, with the settings of the enclosing blocks. */
  get engine(): NativeEngine {
    return this.withSettings(this.base);
  }

  /** @internal The primary's engine for a write; a hard delete (`hard`) also sets the `hard_delete_setting`. */
  writeEngine(hard: boolean): NativeEngine {
    return this.withSettings(this.base, hard);
  }

  /**
   * `engine` with the database settings of the current blocks: the keys of `unscoped()`, the
   * extensions of `skipTriggers()` and, for a hard delete (`hard`), the `hard_delete_setting`.
   * Inside a Postgres transaction it is always an engine with
   * settings once any block set one, so a setting that a block no longer sets is reset before
   * the next statement.
   */
  private withSettings(engine: NativeEngine, hard = false): NativeEngine {
    const names: string[] = [];
    const values: string[] = [];
    const sqlite = this.url.startsWith("sqlite://");
    const skip = skipped.getStore();
    if (skip?.size && sqlite) {
      throw new QueryError("skipTriggers() skips triggers of the database; sqlite has none that a block can skip");
    }
    const open = openKeys.getStore();
    if (open?.size && !sqlite) {
      names.push(this.root.bypassSetting);
      values.push(engine.bypassText([...open].sort()));
    }
    const allowed = allowedWrites();
    const ruleSkips = sqlite || allowed.length === 0 ? [] : engine.writeRuleSkips([...allowed]);
    const triggerSkips = new Set([...(skip ?? []), ...ruleSkips]);
    if (triggerSkips.size) {
      names.push("monorm.skip");
      values.push(`{${[...triggerSkips].sort().join(",")}}`);
    }
    const root = this.root;
    const current = scopeValues.getStore();
    if (current && !sqlite) {
      for (const { key, setting } of root.published) {
        if (key in current) {
          names.push(setting);
          const value = current[key];
          values.push(Array.isArray(value) ? engine.scopeListText(key, value.map(String)) : String(value));
        }
      }
    }
    if (hard && !sqlite && root.hardDeleteSetting) {
      names.push(root.hardDeleteSetting);
      values.push("on");
    }
    // Before any block set a setting, no transaction carries one.
    if (names.length === 0 && (sqlite || this.tx() === null || root.settingsEngines.size === 0)) return engine;
    let byValues = root.settingsEngines.get(engine);
    if (byValues === undefined) root.settingsEngines.set(engine, (byValues = new Map()));
    const key = JSON.stringify([names, values]);
    let held = byValues.get(key);
    if (held === undefined) {
      // A scope value makes a new key for each tenant; an engine is a thin handle on the pool.
      if (byValues.size >= SETTINGS_ENGINES_MAX) byValues.delete(byValues.keys().next().value as string);
      byValues.set(key, (held = engine.withSettings(names, values)));
    }
    return held;
  }

  /** @internal The final table of each model at the `run_code` operation that runs; null elsewhere. */
  tables: Readonly<Record<string, string>> | null = null;

  /** The final table name of `model` (`"Post"`) at the `run_code` operation that runs, as the schema names it at that operation. */
  tableName(model: string): string {
    if (this.tables === null) throw new Error("tableName works inside a run_code operation of a migration");
    const table = this.tables[model];
    if (table === undefined) throw new Error(`no model ${model} at this operation; the models are ${Object.keys(this.tables).sort().join(", ")}`);
    return table;
  }

  /** @internal A view of this database for one `run_code` operation: it shares the root, so it uses the transaction. */
  inCode(tables: Readonly<Record<string, string>>): Database {
    const view = this.primary;
    view.tables = tables;
    return view;
  }

  /** This database without its replicas: every statement goes to the primary. */
  get primary(): Database {
    const view = new Database(this.base, this.url, this.registry, [], this.allowUnfilteredWrites);
    view.root = this.root;
    return view;
  }

  /** @internal The transaction queries on this database run in, if any. */
  tx(): NativeTransaction | null {
    return current.getStore()?.get(this.root) ?? null;
  }

  /** @internal The engine for a read: the next replica outside a transaction, else the primary. */
  reader(): NativeEngine {
    if (this.replicas.length === 0 || this.tx() !== null) {
      return this.engine;
    }
    this.turn = (this.turn + 1) % this.replicas.length;
    return this.withSettings(this.replicas[this.turn]!);
  }

  /**
   * Runs `fn` on a transaction that something else opened and will end (commit or roll back).
   * Statements in `fn` run on `tx`, and `options.scope` sets the `scope.<name>` values.
   * `onCommit` inside `fn` throws `TransactionRequired`: the commit happens outside it. `fn` must not end `tx`. Gives what `fn` gives.
   * A `tenant` option throws `TypeError`: `db.tenant()` is removed.
   */
  bindRequest<T>(
    tx: NativeTransaction,
    options: { readonly scope?: Readonly<Record<string, unknown>> },
    fn: () => Promise<T>,
  ): Promise<T> {
    if ("tenant" in options) throw new TypeError("bindRequest() takes no `tenant` option: db.tenant() is removed; pass `scope` instead");
    const root = this.root;
    checkScope(options.scope ?? {});
    const bound = new Map(callbacks.getStore() ?? []).set(root, noCommitWork());
    const run = async (): Promise<T> => await fn();
    return current.run(new Map(current.getStore() ?? []).set(root, tx), () =>
      callbacks.run(bound, () => scopeValues.run({ ...scopeValues.getStore(), ...listify(options.scope ?? {}) }, run)));
  }

  /** @internal */
  run(ir: IR, params: unknown[]): Promise<unknown> {
    return this.runJson(JSON.stringify(ir), params);
  }

  /** @internal Runs a prepared read on the reader engine; `read(engine)` gives that engine's statement. */
  runPrepared(read: (engine: NativeEngine) => NativePreparedRead, params: unknown[]): Promise<unknown> {
    const prepared = read(this.reader());
    return this.send((tx, trace) => prepared.run(params, tx, trace));
  }

  /** @internal */
  runJson(json: string, params: unknown[]): Promise<unknown> {
    [json, params] = withScope(json, params);
    const engine = READ.test(json) ? this.reader() : this.writeEngine(HARD.test(json));
    const allowed = allowedWrites();
    return this.send((tx, trace) => engine.run(json, params, tx, allowed, trace));
  }

  /**
   * Runs `fn` in a transaction: commits when it resolves, rolls back when it throws.
   * Queries on this database inside it (in this async context, and in work it starts)
   * run in the transaction. Nested calls use savepoints. Gives what `fn` gives.
   *
   * A statement that fails marks its transaction (or savepoint) failed, also when `fn`
   * catches the error: later statements and the commit throw `TransactionAborted`
   * (`cause` is the first error), and nothing commits. Catch errors only around a
   * savepoint, a nested `db.transaction()` call, whose rollback leaves the enclosing
   * transaction usable.
   *
   * With `{ savepoint: false }` a nested call joins the enclosing transaction with no
   * savepoint: an error that leaves it marks the enclosing transaction failed. On an
   * outermost call the option has no effect.
   *
   * `isolation` sets the isolation level of an outermost transaction; SQLite accepts every
   * level and runs it as serializable. `timeout` is one deadline, in seconds, for the whole
   * transaction, counted from the call: it covers the wait for a connection, every
   * statement, idle time in `fn`, and the commit. When it passes, the engine stops the
   * running statement, rolls back, and throws `TransactionTimeoutError`; after that no
   * statement runs and no commit is sent. A nested call takes no options: passing
   * `isolation` or `timeout` throws `QueryError`, and it uses those of the outermost
   * transaction (also with `savepoint: false`).
   */
  async transaction<T>(fn: () => Promise<T>, options: TransactionOptions = {}): Promise<T> {
    const enclosing = this.tx();
    checkTransactionOptions(options, enclosing !== null);
    if (enclosing !== null && options.savepoint === false) {
      try {
        return await fn();
      } catch (e) {
        const message = e instanceof Error ? `${e.name}: ${e.message}` : String(e);
        enclosing.markFailed(message);
        if (!failures.has(enclosing)) failures.set(enclosing, { message, cause: e });
        throw e;
      }
    }
    const outer = enclosing === null;
    let tx: NativeTransaction;
    try {
      tx = await restoreCause(wait(() => this.engine.begin(enclosing, options.isolation ?? null, options.timeout ?? null)), enclosing);
    } catch (e) {
      if (e instanceof QueryError && isolatedBlock.getStore() === true && e.message.includes(SIBLING_SAVEPOINTS)) {
        throw Object.assign(new QueryError(e.message + ISOLATED_HINT), { cause: e });
      }
      throw e;
    }
    const mine: (() => unknown)[] = [];
    const scoped = new Map(callbacks.getStore() ?? []).set(this.root, mine);
    let result: T;
    const txs = new Map(current.getStore() ?? []).set(this.root, tx);
    try {
      result = await current.run(txs, async () => await callbacks.run(scoped, async () => await fn()));
    } catch (e) {
      ended.add(mine);
      await wait(() => tx.rollback());
      throw e;
    }
    ended.add(mine);
    await restoreCause(wait(() => tx.commit()), tx);
    await this.afterCommit(mine, outer);
    return result;
  }

  /** A released savepoint hands its callbacks to the enclosing transaction. */
  private async afterCommit(mine: readonly (() => unknown)[], outer: boolean): Promise<void> {
    if (!outer) {
      callbacks.getStore()!.get(this.root)!.push(...mine);
      return;
    }
    for (const fn of mine) {
      await fn();
    }
  }

  /**
   * Calls `fn()` after the outermost transaction on this database commits; a rollback
   * drops it (a rolled-back savepoint drops only the callbacks registered inside it).
   * Outside a transaction, `fn()` runs at once. A promise result is awaited. Callbacks
   * run in order, outside the transaction; an error in one goes to the caller of
   * `transaction()` and the later ones do not run. A call that the transaction started and
   * that runs this after the transaction ended throws `TransactionRequired`.
   */
  async onCommit(fn: () => unknown): Promise<void> {
    const mine = callbacks.getStore()?.get(this.root);
    if (mine !== undefined && ended.has(mine)) {
      throw new TransactionRequired("onCommit(): the transaction of this call has ended");
    }
    if (mine !== undefined) {
      mine.push(fn);
      return;
    }
    await fn();
  }

  /**
   * Takes an advisory lock on `key`: a lock on a name rather than on rows ("only one
   * worker imports this file at a time").
   *
   * `db.lock(key, options)` holds the lock until the transaction ends and must run inside
   * `db.transaction()`. It waits for the lock unless `nowait`, which gives `false` instead
   * of waiting.
   *
   * `db.lock(key, { session: true, timeout }, fn)` holds the lock while `fn` runs, on a
   * connection of its own, with no transaction, and gives what `fn` gives. It waits at
   * most `timeout` seconds (no limit when absent or `Infinity`; not at all with `nowait`) and throws
   * `LockNotAvailable` when another session still holds the lock.
   *
   * A string key is hashed to a 64-bit one the way the Python package hashes it (the
   * first 8 bytes of its BLAKE2b digest, signed big-endian), so both lock the same name.
   */
  // The transaction form is last: `Parameters<Database["lock"]>` takes the last overload.
  lock<T>(key: bigint | number | string, options: SessionLockOptions, fn: () => Promise<T>): Promise<T>;
  lock(key: bigint | number | string, options?: LockOptions): Promise<boolean>;
  async lock<T>(
    key: bigint | number | string,
    options: LockOptions | SessionLockOptions = {},
    fn?: () => Promise<T>,
  ): Promise<boolean | T> {
    if (options.session === true) {
      return this.sessionLock(key, options, fn!);
    }
    if (fn !== undefined || (options as { timeout?: unknown }).timeout !== undefined) {
      throw new TypeError("db.lock(key, options, fn) and a timeout need `{ session: true }`");
    }
    if (this.url.startsWith("sqlite://")) {
      throw new QueryError("sqlite does not support advisory locks");
    }
    if (this.tx() === null) {
      throw new TransactionRequired(
        "db.lock() outside a transaction would release the lock at once; run it inside `db.transaction(...)` or use `{ session: true }`",
      );
    }
    const [k, name] = lockKey(key);
    const { exclusive = true, nowait = false } = options;
    return this.send((tx, trace) => this.engine.advisoryLock(k, name, Boolean(exclusive), Boolean(nowait), tx!, trace));
  }

  private async sessionLock<T>(key: bigint | number | string, options: SessionLockOptions, fn: () => Promise<T>): Promise<T> {
    if (this.url.startsWith("sqlite://")) {
      throw new QueryError("sqlite does not support advisory locks");
    }
    if (typeof fn !== "function") {
      throw new TypeError("db.lock(key, { session: true }, fn) needs the function to run under the lock");
    }
    const [k, name] = lockKey(key);
    const { exclusive = true, nowait = false, timeout } = options;
    if (timeout !== undefined && !(timeout === Infinity || (timeout >= 0 && timeout <= MAX_TIMEOUT))) {
      throw new RangeError(`lock timeout must be a number of seconds from 0 to ${MAX_TIMEOUT}, or Infinity`);
    }
    const timeoutMs = timeout === undefined || timeout === Infinity ? null : Math.min(Math.ceil(timeout * 1000), 2 ** 31 - 1);
    const engine = this.engine;
    const held = await this.send((_, trace) => engine.sessionLock(k, name, Boolean(exclusive), Boolean(nowait), timeoutMs, trace));
    if (held === null) {
      const after = nowait || timeout === undefined ? "" : ` after ${timeout}s`;
      throw new LockNotAvailable(`advisory lock ${JSON.stringify(String(key))} is held by another session${after}`);
    }
    try {
      return await fn();
    } finally {
      await this.send((_, trace) => held.release(trace));
    }
  }

  /** Runs raw SQL (one or more statements); gives the number of rows affected. */
  execute(sql: string): Promise<number> {
    return this.send((tx, trace) => this.engine.execute(sql, tx, trace), { raw: true });
  }

  /**
   * Runs one raw SQL query with parameters; gives its rows as objects by column name.
   *
   * Placeholders are `$1, $2, ...` on Postgres and `?` on SQLite. A parameter's type
   * comes from its JS value (`bigint` and integer numbers are `bigint`, strings `text`,
   * plain objects and arrays JSON); cast in the SQL where the column needs another type
   * (`$1::uuid`). Cells come back by the column types the database reports. Runs in the
   * current transaction, and query hooks see it.
   */
  fetch(sql: string, ...params: unknown[]): Promise<Record<string, unknown>[]> {
    return this.send((tx, trace) => this.engine.fetch(sql, params, tx, trace));
  }

  /** One admin log row, written by Rust on the current transaction. `entry` is its JSON; answers the id. */
  adminLog(entry: string): Promise<number> {
    return wait(() => this.engine.adminLog(entry, this.tx()));
  }

  /** Raw query whose columns are all read as text. For tooling (migrations). */
  fetchText(sql: string): Promise<(string | null)[][]> {
    return wait(() => this.engine.fetchText(sql, this.tx()));
  }

  /**
   * Creates the whole schema (extensions, tables, constraints, indexes, functions,
   * triggers) with `IF NOT EXISTS` / `OR REPLACE` DDL, in one transaction. A development
   * and test helper: it never alters what exists. Evolving databases use migrations.
   */
  createTables(): Promise<void> {
    return wait(() => this.engine.createTables());
  }

  /**
   * `REFRESH MATERIALIZED VIEW` for a materialized view model (PostgreSQL only).
   * `{ concurrently: true }` keeps the view readable during the refresh; PostgreSQL needs a
   * unique index on the view for it. Rejects with `QueryError` for a plain view, any other
   * model, and SQLite. Runs in the current transaction.
   */
  refresh(model: { readonly _meta: ModelMeta }, options: { concurrently?: boolean } = {}): Promise<void> {
    return wait(() => this.engine.refresh(model._meta.label, options.concurrently ?? false, this.tx()));
  }

  /** `DROP TABLE ... CASCADE` every model table and drop generated functions;
   * extensions stay. */
  dropTables(): Promise<void> {
    return wait(() => this.engine.dropTables());
  }

  /** @internal Empties every model table and restarts identities (`isolated()` in truncate mode). */
  truncateTables(): Promise<void> {
    return wait(() => this.engine.truncateTables());
  }

  /** @internal The onCommit callbacks of the innermost transaction of this database, if one is open. */
  pendingCallbacks(): { list: (() => unknown)[]; ended: boolean } | undefined {
    const list = callbacks.getStore()?.get(this.root);
    return list === undefined ? undefined : { list, ended: ended.has(list) };
  }

  /** Closes the pools of the primary and of each replica. */
  async close(): Promise<void> {
    if (this.root !== this) {
      return this.root.close();
    }
    declared.delete(this);
    valueBypass.delete(this);
    listForm.delete(this);
    skippable.delete(this);
    await wait(() => this.base.close());
    for (const replica of this.replicas) {
      await wait(() => replica.close());
    }
    if (defaultDb === this) {
      defaultDb = undefined;
    }
  }

  toString(): string {
    return `Database(${this.url.split("@").pop()})`;
  }
}

export interface ConnectOptions {
  readonly maxConnections?: number;
  /** Make this the database queries use unless `.using(db)` says otherwise. */
  readonly default?: boolean;
  /** The models to compile (the default registry unless given). */
  readonly registry?: Registry;
  /** Switch database capabilities off (`"ilike"`, `"update_from_values"`, ...) to test
   * the SQL other databases get. */
  readonly disable?: readonly string[];
  /** URLs of read replicas: reads outside a transaction go to one of them, in turn;
   * writes and every statement in a transaction go to the primary. */
  readonly replicas?: readonly string[];
  /** Let `update()` and `delete()` run on a query set with no filter (they throw
   * `UnfilteredWriteError` otherwise; `.all()` marks one that writes every row on purpose). */
  readonly allowUnfilteredWrites?: boolean;
}

/**
 * Opens a connection pool. Import your model modules first: the schema is compiled from
 * the models registered at this point.
 */
export async function connect(url: string, options: ConnectOptions = {}): Promise<Database> {
  const reg = options.registry ?? defaultRegistry;
  await reg.loadApps();
  const schema = reg.native();
  const open = (u: string) =>
    wait(() => call(() => native().connect(u, schema, options.maxConnections ?? 10, [...(options.disable ?? [])])));
  const engine = await open(url);
  const readers: NativeEngine[] = [];
  try {
    for (const replica of options.replicas ?? []) {
      readers.push(await open(replica));
    }
  } catch (e) {
    for (const opened of [engine, ...readers]) {
      await wait(() => opened.close());
    }
    throw e;
  }
  const db = new Database(engine, url, reg, readers, options.allowUnfilteredWrites ?? false);
  declared.set(db, engine.scopeKeysOpen() ? null : new Set(engine.scopeKeys()));
  db.published = [...engine.publishedScopeSettings()].sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
  db.bypassSetting = engine.bypassSetting();
  db.hardDeleteSetting = engine.hardDeleteSetting();
  if (engine.bypassIsValue()) valueBypass.add(db);
  if (engine.scopeListForm()) listForm.add(db);
  skippable.set(db, new Set(engine.skippableTriggers()));
  if (options.default ?? true) {
    defaultDb = db;
  }
  return db;
}

/** The default database ({@link connect}ed last with `default: true`). */
export function getDatabase(): Database {
  if (defaultDb === undefined) {
    throw new NotConnected("no default database; call `await connect(url)` first");
  }
  return defaultDb;
}

/**
 * Runs `fn` with the values that `scope.<name>` reads in default filters
 * (a filter such as `shop_id == scope.shop`). A query on a model whose default filter
 * reads a value that no enclosing `scope()` sets throws `QueryError`. Inner values
 * replace outer ones. Gives what `fn` gives.
 *
 * A key takes an array of values (`scope({ shop: [1, 2] }, fn)`) when the datasource sets
 * `scope_prefix`: a read then matches the rows of any of them, and a write needs a cell that is
 * one of them. Rejects with `TypeError` for a key that no open database's schema declares, for
 * `null`, `undefined`, an empty string, an array when no open database sets `scope_prefix`, and
 * an empty array or an array with an empty item or an item that holds `,`.
 */
export async function scope<T>(values: Readonly<Record<string, unknown>>, fn: () => Promise<T>): Promise<T> {
  checkScope(values);
  // `await` inside: a returned thenable (a query set) must run while the values are set.
  return scopeValues.run({ ...scopeValues.getStore(), ...listify(values) }, async () => await fn());
}

/** The values with each `Set` as a sorted array: the form that statements and settings read. */
function listify(values: Readonly<Record<string, unknown>>): Record<string, unknown> {
  return Object.fromEntries(Object.entries(values).map(([k, v]) => [k, v instanceof Set ? [...v].sort((a, b) => (String(a) < String(b) ? -1 : 1)) : v]));
}

/** @internal Refuses a scope value that no statement could use: see {@link scope}. */
export function checkScope(values: Readonly<Record<string, unknown>>): void {
  defaultRegistry.assertReady("scope()");
  for (const [key, value] of Object.entries(values)) {
    if (value === null || value === undefined) {
      throw new TypeError(`scope({ ${key}: ${value} }): a scope value is never ${value}; leave the key out to set no value`);
    }
    if (Array.isArray(value) || value instanceof Set) {
      if (declared.size > 0 && listForm.size === 0) {
        throw new TypeError(`scope({ ${key}: [...] }): a list of values needs scope_prefix in the datasource; a scope key takes one value`);
      }
      const items = [...value];
      if (items.some((item) => item === null || item === undefined)) {
        throw new TypeError(`scope({ ${key}: [...] }): a scope value is never null or undefined; leave the item out`);
      }
      for (const db of listForm) call(() => db.engine.scopeListText(key, items.map(String)));
    }
    if (value === "") {
      throw new TypeError(`scope({ ${key}: "" }): a scope value is never empty; a pooled connection reads '' for no value`);
    }
  }
  if (declared.size > 0 && ![...declared.values()].includes(null)) {
    const valid = new Set([...declared.values()].flatMap((s) => [...(s ?? [])]));
    const unknown = Object.keys(values).filter((k) => !valid.has(k)).sort();
    if (unknown.length > 0) {
      throw new TypeError(`scope() has no key ${unknown.join(", ")}: the schema declares ${[...valid].sort().join(", ") || "no scope key"}`);
    }
  }
}

/** @internal Sets the keys that `scope()` accepts for `db`; a test uses it for a schema that declares none. */
export function declareScopeKeys(db: Database, keys: readonly string[]): void {
  declared.set(db, new Set(keys));
}

function everyKey(): string[] {
  const sets = [...valueBypass].map((db) => declared.get(db));
  if (sets.length === 0 || sets.includes(null) || sets.includes(undefined)) {
    throw new TypeError(
      sets.length === 0
        ? "unscoped() needs at least one key: name each scope key to open"
        : "unscoped() with no key cannot list the keys: a hook reads the scope, so name each scope key to open",
    );
  }
  return [...new Set(sets.flatMap((s) => [...(s ?? [])]))].sort();
}

/**
 * Runs `fn` with the named scope keys open: the fill, the check and the app read filter of each
 * key are off, in `fn` and in work it starts. On Postgres it also sets the bypass setting
 * (`monorm.bypass` by default) to the open keys for the policies of the database. A write that
 * needs a key that is neither open nor set throws `ScopeMissing`. Each key must be declared by the
 * schema of an open database (`TypeError` otherwise). With no key it opens every key, for a database whose
 * datasource sets `scope_bypass`. A nested block adds its keys to those of the outer block. With `scope_bypass`
 * a statement throws when the open keys are not all keys. Gives what `fn` gives.
 */
export async function unscoped<T>(keys: readonly string[], fn: () => Promise<T>): Promise<T> {
  defaultRegistry.assertReady("unscoped()");
  if (keys.length === 0) keys = everyKey();
  if (declared.size > 0 && ![...declared.values()].includes(null)) {
    const valid = new Set([...declared.values()].flatMap((s) => [...(s ?? [])]));
    const unknown = keys.filter((k) => !valid.has(k)).sort();
    if (unknown.length > 0) {
      throw new TypeError(`unscoped() has no key ${unknown.join(", ")}: the schema declares ${[...valid].sort().join(", ") || "no scope key"}`);
    }
  }
  return openKeys.run(new Set([...(openKeys.getStore() ?? []), ...keys]), async () => await fn());
}

/**
 * Runs `fn` with the triggers of the named extensions off, for a database role that the schema
 * lists in `bypass_roles`. It sets `monorm.skip`. Only an extension that declares skippable
 * triggers can be named (`TypeError` otherwise); soft-delete and scope triggers never are. A
 * statement on SQLite throws `QueryError`. Gives what `fn` gives.
 */
export async function skipTriggers<T>(extensions: readonly string[], fn: () => Promise<T>): Promise<T> {
  if (extensions.length === 0) {
    throw new TypeError("skipTriggers() needs at least one extension name");
  }
  if (skippable.size > 0) {
    const valid = new Set([...skippable.values()].flatMap((s) => [...s]));
    const unknown = extensions.filter((e) => !valid.has(e)).sort();
    if (unknown.length > 0) {
      throw new TypeError(`skipTriggers() has no skippable triggers for ${unknown.join(", ")}: the schema declares ${[...valid].sort().join(", ") || "none"}`);
    }
  }
  return skipped.run(new Set([...(skipped.getStore() ?? []), ...extensions]), async () => await fn());
}

/** @internal The scope of this async context: the values that `scope.<name>` reads, and
 * {@link OPEN} for each key that `unscoped()` opens (an open key wins over a value). */
export function currentScope(extra?: Readonly<Record<string, unknown>>): Readonly<Record<string, unknown>> {
  const merged: Record<string, unknown> = { ...scopeValues.getStore(), ...listify(extra ?? {}) };
  for (const key of openKeys.getStore() ?? []) merged[key] = OPEN;
  return merged;
}

/** @internal The key of a prepared statement's scope: each name, an open one with a `!` before it and a list one with a `*`. */
export function scopeShape(scope: Readonly<Record<string, unknown>>): string[] {
  return Object.entries(scope).map(([name, value]) => (value === OPEN ? `!${name}` : Array.isArray(value) ? `*${name}` : name));
}

/** @internal The values of the set keys of `scope`, in the order of {@link scopeShape}. */
export function scopeParams(scope: Readonly<Record<string, unknown>>): unknown[] {
  return Object.values(scope).filter((value) => value !== OPEN);
}

/** @internal The `scope` map of a statement: a set key gets a parameter index from `base` (plus the engine's `LIST_INDEX` for a list), an open key the engine's `OPEN_INDEX`. */
export function scopeIndex(shape: readonly string[], base: number): Record<string, number> {
  const index: Record<string, number> = {};
  const { OPEN_INDEX, LIST_INDEX } = native();
  let next = base;
  for (const name of shape) {
    if (name.startsWith("!")) index[name.slice(1)] = OPEN_INDEX;
    else if (name.startsWith("*")) index[name.slice(1)] = next++ + LIST_INDEX;
    else index[name] = next++;
  }
  return index;
}

/** @internal `json` (a statement's IR, or with `key` a list wrapped under it) with the
 * scope's parameter indexes, and `params` with the scope's values appended. */
export function withScope(json: string, params: unknown[], key?: string): [string, unknown[]] {
  const scope = currentScope();
  if (Object.keys(scope).length === 0) {
    return [json, params];
  }
  const index = JSON.stringify(scopeIndex(scopeShape(scope), params.length));
  const op = key === undefined ? `${json.slice(0, -1)}${json.slice(1, -1).trim() ? "," : ""}"scope":${index}}` : `{"${key}":${json},"scope":${index}}`;
  return [op, [...params, ...scopeParams(scope)]];
}

/** A validated lock key: a decimal 64-bit integer, or the UTF-8 name the engine hashes. */
function lockKey(key: bigint | number | string): [string, Buffer | null] {
  if (typeof key === "string") {
    return ["0", Buffer.from(new TextEncoder().encode(key))];
  }
  if (typeof key === "bigint" || Number.isSafeInteger(key)) {
    const k = BigInt(key);
    if (k !== BigInt.asIntN(64, k)) {
      throw new RangeError("lock key must fit in 64 bits");
    }
    return [String(k), null];
  }
  if (typeof key === "number" && Number.isInteger(key)) {
    throw new TypeError(`lock key ${key} is not a safe integer: pass it as a bigint`);
  }
  throw new TypeError(`lock key must be an integer or a string, got ${String(key)}`);
}

/** `db`, or the default database. */
export function resolve(db: Database | undefined): Database {
  return db ?? getDatabase();
}
