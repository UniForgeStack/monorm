/** Bound query sets: reads of rows named by objects the caller already holds. */
import { Column, Labeled, or, type Expression } from "./expr.js";
import { resolve, type Database } from "./db.js";
import { QueryError } from "./errors.js";
import { merge } from "./loading.js";
import { DB, INTERNAL, fieldValue, invalidateReference, registerBoundHost, type Instance, type ModelMeta, type Row } from "./model.js";
import type { Cte } from "./cte.js";
import { prefetch, registerBound, QuerySet, type WriteStatement, type Allowed, type LoadAll, type LoadItem, type LockOptions, type Narrow, type RootNames, type UpdateManyOptions, type UpdateManyRow } from "./query.js";
import type { QueryInspection } from "./inspection.js";
import { key } from "./value-key.js";
import { slot, type DeleteArgs, type ModelSpec } from "./meta.js";

/** Keys in one read statement: a large set stays under the parameter cap and the expression depth limit.
 * A composite key takes half, as its OR of ANDs is two levels deep per key and SQLite stops at depth 1000. */
const BOUND_KEY_CHUNK = 500;

type Cond<S extends string> = Expression<boolean | null, Allowed<S>, unknown>;

/** The methods that a model's bound-safe extension mixins add, from `M["boundQueries"]`. */
export type BoundQueriesOf<M extends ModelSpec> = M extends { readonly boundQueries: infer Q } ? Omit<Q, keyof BoundQuerySet<ModelSpec, unknown>> : {};

/** A bound query set of `M` with the members of its extensions: what the builder methods give. */
export type BoundQuerySetOf<M extends ModelSpec, R = Instance<M>, S extends string = M["name"]> = BoundQuerySet<M, R, S> & BoundQueriesOf<M>;

/**
 * A query set filtered to the primary keys of objects you hold. `await` fills each matched
 * object in place (selected fields are overwritten, other loaded fields keep their value,
 * a relation whose key changed is dropped) and gives the matched objects in input order.
 * Objects whose row does not match stay unchanged. Each `await` queries afresh.
 *
 * ```ts
 * const posts = await of(held).filter(Post.published).load(Post.title);
 * ```
 *
 * It has no ordering, slicing or one-row methods: the result is the objects you gave.
 */
export class BoundQuerySet<M extends ModelSpec, R = Instance<M>, S extends string = M["name"]> implements PromiseLike<R[]> {
  declare readonly "~bound"?: [M, R, S];

  /** @internal */
  constructor(
    private readonly meta: ModelMeta,
    private readonly objs: readonly Row[],
    private readonly inner: QuerySet<ModelSpec>,
    private readonly items: readonly LoadItem<ModelSpec>[] = [],
    private readonly guarded = false,
  ) {}

  private next(inner: QuerySet<ModelSpec>, items = this.items): never {
    return new (this.constructor as typeof BoundQuerySet)(this.meta, this.objs, inner, items, this.guarded) as never;
  }

  /** @internal This set, marked as guarded: its filters match the loaded guard values of the rows, so a write extension adds no such check. */
  _guard(): this {
    return new (this.constructor as typeof BoundQuerySet)(this.meta, this.objs, this.inner, this.items, true) as never;
  }

  /** Keep the objects whose row also matches all `conditions`. */
  filter(...conditions: readonly Cond<S>[]): BoundQuerySetOf<M, R, S> {
    return this.next((this.inner.filter as (...c: unknown[]) => QuerySet<ModelSpec>)(...conditions));
  }

  /** Drop the objects whose row matches all `conditions`. */
  exclude(...conditions: readonly Cond<S>[]): BoundQuerySetOf<M, R, S> {
    return this.next((this.inner.exclude as (...c: unknown[]) => QuerySet<ModelSpec>)(...conditions));
  }

  /** Columns and relations to read, as {@link QuerySet.load}; the objects keep the fields not named. */
  load<const C extends readonly LoadItem<M, S>[]>(...items: C): BoundQuerySetOf<M, Narrow<R, M, RootNames<C>> & LoadAll<C>, S> {
    return this.next((this.inner.load as (...i: unknown[]) => QuerySet<ModelSpec>)(...items), [...this.items, ...items] as never);
  }

  /**
   * `QuerySet.join()` for a read: filter and annotate the objects by a CTE (`load(cte.c.x.label(...))`).
   * A key that comes back twice throws `QueryError`; with `outer`, an unmatched object gets `null`.
   */
  join<N extends string, C, const On extends Expression<boolean | null, Allowed<S | N>, unknown>>(
    cte: Cte<N, C, ModelSpec | null>,
    on: On,
    options: { readonly outer?: boolean } = {},
  ): BoundQuerySetOf<M, R, S | N> {
    return this.next((this.inner.join as (c: unknown, o: unknown, opt: unknown) => QuerySet<ModelSpec>)(cte, on, options));
  }

  /** `FOR UPDATE` (or `FOR SHARE`) on the rows read. */
  lock(options?: LockOptions): BoundQuerySetOf<M, R, S> {
    return this.next((this.inner.lock as (o?: LockOptions) => QuerySet<ModelSpec>)(options));
  }

  /** Read from `db` instead of the database of the objects. */
  using(db?: Database | "primary"): BoundQuerySetOf<M, R, S> {
    return this.next(this.inner.using(db === "primary" ? this.database().primary : db));
  }

  /** Skip the model's query defaults (all, or the named ones). */
  withoutDefaults(...names: string[]): BoundQuerySetOf<M, R, S> {
    return this.next((this.inner.withoutDefaults as (...n: string[]) => QuerySet<ModelSpec>)(...names));
  }

  /** Skip the relations that `load()` and the model's defaults would add. */
  withoutRelated(): BoundQuerySetOf<M, R, S> {
    return this.next(this.inner.withoutRelated());
  }

  /** How many of the objects' rows match. With a `join()` it reads the keys, to apply the
   * one-row-per-object rule of a read; otherwise it is `COUNT(*)` per chunk. */
  async count(): Promise<number> {
    if (this.inner.state.joins.length) return (await this.fetchRows(true)).length;
    let total = 0;
    for (const qs of this.readQueries()) total += (await qs.count()) as number;
    return total;
  }

  /** Whether at least one of the objects' rows matches. */
  async exists(): Promise<boolean> {
    if (this.inner.state.joins.length) return (await this.fetchRows(true)).length > 0;
    for (const qs of this.readQueries()) if (await qs.exists()) return true;
    return false;
  }

  /** The SQL of the first statement of the root read. It can't show the one-row-per-object check of a `join()`, which looks at the rows. */
  sql(): string {
    return this.readQueries()[0]!.sql();
  }

  /** The SQL and plan of the first statement of the root read. */
  inspect(): QueryInspection {
    return this.readQueries()[0]!.inspect();
  }

  /** The database's plan for the first statement of the root read, as {@link QuerySet.explain}. */
  explain(options: { readonly analyze?: boolean } = {}): Promise<string> {
    return this.readQueries()[0]!.explain(options);
  }

  then<A = R[], B = never>(onfulfilled?: ((rows: R[]) => A | PromiseLike<A>) | null, onrejected?: ((reason: unknown) => B | PromiseLike<B>) | null): Promise<A | B> {
    return this.run().then(onfulfilled, onrejected);
  }

  /**
   * Set `values` on the rows of the objects, fill the objects from the updated rows and give
   * the updated objects in input order.
   */
  async update(values: M["update"]): Promise<R[]> {
    const names = Object.keys(values as object);
    if (!names.length) return [];
    if (this.distinct().length > 1 && this.meta.key.some((f) => names.includes(f.name))) {
      throw new TypeError("a bound update of 2 or more objects cannot assign a key field: the rows cannot be matched to the objects afterwards");
    }
    return this._write((qs) => qs.update(values as never));
  }

  /**
   * `UPDATE` each object's row to its own values, as {@link QuerySet.updateMany}, fill the objects
   * from the updated rows and give the updated objects in input order. Each row holds the primary
   * key of a bound object and the fields to set.
   */
  async updateMany(rows: readonly UpdateManyRow<M>[], options: UpdateManyOptions<M> = {}): Promise<R[]> {
    const held = new Set(this.objs.map((o) => rowKey(this.meta, o)));
    for (const row of rows) {
      if (!held.has(rowKey(this.meta, row as Row))) {
        const value = this.meta.key.map((f) => (row as Row)[f.name]);
        throw new TypeError(`updateMany() row ${JSON.stringify(value.length === 1 ? value[0] : value, (_, v) => typeof v === "bigint" ? String(v) : v)} is not the key of a bound ${this.meta.name} object`);
      }
    }
    if (!rows.length) return [];
    return this._write((qs) => qs.updateMany(rows as never, options as never));
  }

  /**
   * `DELETE` the rows of the objects and give the objects whose row was deleted (or, for a
   * delete rewrite, updated), filled from the returned rows.
   */
  async delete(..._view: DeleteArgs<M>): Promise<R[]> {
    return this._write((qs) => qs.delete());
  }

  /** @internal Run the write `op` builds on the query set of the objects' rows and fill the objects from the rows it returns; `extra` fields are read back for a partial object too. */
  async _write(op: (qs: QuerySet<ModelSpec>) => WriteStatement<ModelSpec>, extra: readonly string[] = []): Promise<R[]> {
    const { meta } = this;
    if (this.inner.state.joins.length > 0) {
      throw new QueryError("a bound write changes the rows of its objects; it can't run on a query set with join()");
    }
    const first = this.distinct();
    const query = this.inner.using(this.database()).filter(this.keyFilter(first) as never);
    let names: string[] | undefined;
    if (this.objs.some((o) => o[INTERNAL])) {
      const loaded = new Set<string>();
      for (const o of this.objs) for (const f of meta.fieldList) if (Object.hasOwn(o, slot(f))) loaded.add(f.ir);
      names = [...new Set([...loaded, ...extra])];
    }
    const write = op(query);
    // one object, one row: the write may have changed the key, so the row is matched by the filter
    return this.fill((await (names ? write.returningFields(names) : write.returning())) as Row[], true);
  }

  /** Merge each row into the object of its key and give the filled objects in input order. */
  private fill(rows: readonly Row[], singleRow = false): R[] {
    const { meta } = this;
    const byKey = new Map(rows.map((r) => [rowKey(meta, r), r]));
    const only = singleRow && this.objs.length === 1 && rows.length === 1 ? rows[0] : undefined;
    const out: Row[] = [];
    for (const o of this.objs) {
      const row = only ?? byKey.get(rowKey(meta, o));
      if (row === undefined) continue;
      merge(o, row, true, invalidateReference);
      out.push(o);
    }
    return out as R[];
  }

  /** The first object of each distinct primary key. */
  private distinct(): Row[] {
    const seen = new Set<string>();
    return this.objs.filter((o) => { const id = rowKey(this.meta, o); return !seen.has(id) && seen.add(id); });
  }

  private keyFilter(first: readonly Row[]): Expression<boolean | null, never, unknown> {
    const { meta } = this;
    const values = first.map((o) => o["pk"]);
    return (meta.key.length === 1
      ? values.length === 1 ? meta.column(meta.key[0]!).eq(values[0] as never) : meta.column(meta.key[0]!).in(values as never)
      : or(...values.map((v) => meta.keyMatch(meta.key, v)) as [never])) as never;
  }

  /** The inner query sets of a read, one for each chunk of the distinct keys. */
  private readQueries(): QuerySet<ModelSpec>[] {
    const base = this.inner.using(this.database());
    const first = this.distinct();
    const out: QuerySet<ModelSpec>[] = [];
    const size = this.meta.key.length === 1 ? BOUND_KEY_CHUNK : BOUND_KEY_CHUNK / 2;
    for (let i = 0; i < first.length; i += size) out.push(base.filter(this.keyFilter(first.slice(i, i + size)) as never));
    return out;
  }

  private database(): Database {
    const { objs } = this;
    const given = this.inner.state.db;
    const db = resolve(given ?? (objs[0]![DB] as Database | undefined));
    if (given === undefined && objs.some((o) => resolve(o[DB] as Database | undefined) !== db)) {
      throw new QueryError("of() takes objects from one database; pass using() to read another");
    }
    return db;
  }

  /** The rows of the read by key. A join that returns a key twice throws: a bound read keeps one row per object. */
  private async fetchRows(keysOnly: boolean): Promise<Row[]> {
    const { meta } = this;
    const st = this.inner.state;
    const keys = meta.key.map((f) => f.ir);
    const rows: Row[] = [];
    const seen = new Set<string>();
    for (let qs of this.readQueries()) {
      // a filter or a lock reads the key fields only, so a partial object keeps its shape
      if (keysOnly) qs = (qs as unknown as { clone(c: object): QuerySet<ModelSpec> }).clone({ loads: [] }).derived().onlyFields(keys);
      for (const row of await (qs as unknown as { fetch(): Promise<Row[]> }).fetch()) {
        const id = rowKey(meta, row);
        if (seen.has(id)) {
          throw new QueryError(`join(${st.joins.map(([cte]) => cte.name).join(", ")}) returned ${meta.name} ${JSON.stringify(row["pk"], (_, v) => typeof v === "bigint" ? String(v) : v)} more than once; a bound read keeps one row per object`);
        }
        seen.add(id);
        rows.push(row);
      }
    }
    return rows;
  }

  private async run(): Promise<R[]> {
    const { meta, objs } = this;
    const st = this.inner.state;
    const db = this.database();
    const loads = st.loads ?? [];
    const relationOnly = loads.length > 0 && !loads.some((i) => i instanceof Labeled || (i instanceof Column && !i.path.length));
    // no root column to read: the keys come from the objects
    if (relationOnly && !st.filters.length && st.lock === undefined && !st.joins.length) {
      await prefetch(objs, ...this.items, { using: db, withoutDefaults: st.withoutDefaults });
      return [...objs] as R[];
    }
    const rows = await this.fetchRows(relationOnly);
    const matched = this.fill(rows);
    if (relationOnly) await prefetch(matched as object[], ...this.items, { using: db, withoutDefaults: st.withoutDefaults });
    return matched;
  }
}

/** @internal */
export function rowKey(meta: ModelMeta, row: Row): string {
  return meta.key.map((f) => { const k = key(fieldValue(row, f.name)); return `${typeof k}:${String(k)}`; }).join("\0");
}

registerBoundHost((name) => name in BoundQuerySet.prototype);

registerBound((qs, objs) => {
  const meta = qs.meta;
  const where = (qs as { relation?: unknown }).relation !== undefined || qs.state.via !== undefined ? "a relation query set" : undefined;
  if (where) throw new TypeError(`of() does not take ${where}; use ${meta.name}.objects.of()`);
  const s = qs.state;
  const extra = s.order.length ? "ordering" : s.limit !== undefined || s.offset !== undefined ? "a slice" : s.required ? "require()" : s.joins.length ? "a join" : s.from !== undefined ? "a source other than the table" : undefined;
  if (extra) throw new TypeError(`of() does not take a query set with ${extra}`);
  if (!objs.length) throw new TypeError("of() takes at least one object");
  for (const o of objs) {
    if ((o as { constructor?: { meta?: ModelMeta } }).constructor?.meta !== meta) throw new TypeError(`of() takes objects of one model: ${meta.name}`);
    if ((o as Row)["pk"] == null) throw new TypeError(`of() takes objects with a primary key: ${meta.name}`);
  }
  const cls = (meta.boundSet ??= meta.boundMixins.reduce<unknown>((base, mixin) => mixin(base as never), BoundQuerySet)) as typeof BoundQuerySet;
  return new cls(meta, objs as Row[], qs);
});

/** A bound query set for `objs`, objects of one model: `of(posts).load(Post.author)`. */
export function of<R extends { qs(): BoundQuerySet<ModelSpec, unknown> }>(objs: R | Iterable<R>): R extends { qs(): BoundQuerySet<infer M, unknown> } ? BoundQuerySetOf<M, R> : never {
  const list = typeof objs === "object" && objs !== null && Symbol.iterator in objs ? [...(objs as Iterable<R>)] : [objs as R];
  if (!list.length) throw new TypeError("of() takes at least one object");
  const meta = (list[0] as { constructor?: { meta?: ModelMeta } }).constructor?.meta;
  if (meta === undefined) throw new TypeError("of() takes model instances");
  return (meta.objects as QuerySet<ModelSpec> & { of(o: readonly R[]): unknown }).of(list) as never;
}
