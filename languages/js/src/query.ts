/**
 * Query sets: immutable query builders. Nothing runs until a terminal method is called:
 * `all()`, `first()`, `get()`, `count()`, ... (or `for await`); writes run when awaited.
 */

import { inspection, inspector, emptyInspection, type QueryInspection } from "./inspection.js";
import { Builder } from "./build.js";
import type { BoundQuerySet, BoundQuerySetOf } from "./bound.js";
import { checkScope, currentScope, resolve, scopeIndex, scopeParams, scopeShape, withScope, type Database } from "./db.js";
import {
  asCondition,
  Column,
  Condition,
  Ctes,
  Expression,
  Func,
  IRContext,
  Labeled,
  Node,
  orderings,
  Ordering,
  PATH,
  ParamRef,
  RowsRef,
  type RowOf,
  RelationPath,
  Slot,
  SlotParams,
  slotValue,
  and,
  constantTruth,
  differs,
  exists,
  noAlias,
  not,
  or,
  outer,
  resolveNullRule,
  type CteLike,
  type ExistsQuery,
  type IR,
  type Many,
  type NearestOf,
  type OuterOf,
  type ParamValues,
  type PathState,
  type SlotTransform,
  type Source,
  type Subquery,
} from "./expr.js";
import { NotLoaded, QueryError, TransactionRequired, UnfilteredWriteError } from "./errors.js";
import { irNames, type DefaultNames, type DeleteArgs, type Hop, type HopKind, type In, type ModelSpec, type RelationMeta } from "./meta.js";
import { DB, IndexRef, columnOf, fieldValue, RELATED, registerQueries, shellRegistry, type Instance, type ModelClass, type ModelMeta } from "./model.js";
import { call, wait, type NativeMany, type NativeInspector, type NativePreparedRead, type NativePreparedWrite, type NativeReturned, type NativeSelect, type NativeTrace, type NativeTransaction } from "./native.js";
import { adaptValues, adaptedCopyRows, adaptedInsert, adaptedInsertMany, adaptedUpdate, adaptedUpdateMany, FieldAdapterError, prepareValues, splitAdapted, splitBatch } from "./adapters.js";
import { assignments, lookupValues, prepareRows, prepareUpdateRows, prepareAttach, prepareAttachMany, type RowExprs } from "./write.js";
import { after, checkPaging, decodeCursor, encodeCursor, fingerprint, keyset, type Page, type PageOptions } from "./pagination.js";
import { allowedWrites } from "./protection.js";
import { PreparedWrite, prepareInsertMany, prepareInsertOne, prepareSet, prepareUpdateManyRows, refuseEmptyUpdateValues, type WriteShape } from "./prepared-write.js";
import { active as debugging, atSite, internalLoop, relationLoad, siteNow } from "./debug.js";
import type { Cte, CteColumnsOf, CteSelf } from "./cte.js";
import type { Select, SelectItems, SelectRow, ItemsParams, ItemsOuter } from "./select.js";

// -- type helpers ---------------------------------------------------------------------------------

/** Ids per query in `inBulk()`, well below Postgres' 65535 parameters. */
const IN_BULK_CHUNK = 10_000;

/** Rows after `last` in the order of `key`: `(a, b) > (x, y)` as `a > x OR (a = x AND b > y)`. */
function keyAfter(key: readonly Column<unknown, string>[], last: readonly unknown[]): Condition<string, never> {
  return or(...key.map((c, i) => and(...key.slice(0, i).map((p, j) => p.eq(last[j] as never)), c.gt(last[i] as never)))) as never;
}
// getOrInsert: rounds of read, then insert, before a concurrent delete wins.
const GET_OR_INSERT_ROUNDS = 3;

export type UnionToIntersection<U> = (U extends unknown ? (x: U) => void : never) extends (x: infer I) => void ? I : never;
/** Flattens an intersection for readable hovers. */
export type Simplify<T> = { [K in keyof T]: T[K] } & {};

/** What a query's expressions may read: its own sources, to-many paths (in filters),
 * and columns of enclosing queries. */
export type Allowed<S extends string> = S | Many | OuterOf<string> | NearestOf<string>;
/** Expressions allowed where rows must not repeat (ordering, `select()`, grouping). */
export type AllowedOne<S extends string> = S | OuterOf<string> | NearestOf<string>;

/** A row of `updateMany()`: plain values, or expressions over the model's own columns (never for the primary key). */
export type UpdateManyRow<M extends ModelSpec> = [M["updateRow"]] extends [never]
  ? never
  : { [K in keyof M["updateRow"]]: M["updateRow"][K] | (K extends keyof M["update"] ? Extract<M["update"][K], Expression<any, any, {}>> : never) };

/** The options of `updateMany()`: `updateValues` sets fields to the same expression for every row, and `excluded(column)` in it reads the row's value of that column. */
export interface UpdateManyOptions<M extends ModelSpec> {
  readonly batchSize?: number;
  readonly updateValues?: M["update"];
}

/** A field name in `orderBy`: `"createdAt"` ascending, `"-createdAt"` descending. */
export type FieldOrder<M extends ModelSpec> = (keyof M["data"] & string) | `-${keyof M["data"] & string}`;

type ItemScope<I> = I extends Expression<unknown, infer S, unknown> ? S : I extends Ordering<infer S, unknown> ? S : never;
type ItemParams<I> = I extends Expression<unknown, string, infer P> ? P : I extends Ordering<string, infer P> ? P : {};
export type ScopesOf<C extends readonly unknown[]> = ItemScope<C[number]>;
export type ParamsOfAll<C extends readonly unknown[]> = UnionToIntersection<{ [K in keyof C]: ItemParams<C[K]> }[number]>;
/** The `outer()` references among scopes `S` (a wide `^${string}`, which only comes
 * from context-inferred type arguments, is none). */
export type OuterRefs<S extends string, Own extends string> = S extends `^${infer R}`
  ? string extends R
    ? never
    : S
  : S extends `~${infer R}`
    ? string extends R
      ? never
      : R extends Own
        ? never
        : OuterOf<R>
    : never;

/** `[]` when the query can run as is; otherwise an argument nobody can pass, whose name
 * says why. */
export type Runnable<P, X extends string> = [X] extends [never]
  ? [keyof P] extends [never]
    ? []
    : [error: "this query has param() placeholders: run it through .prepare()"]
  : [error: "this query reads outer() columns: use it inside exists(), in() or asScalar()"];

/** The `this` of `then()`: awaiting a query that can't run on its own is a type error
 * (TS1320) that names what is missing. */
export type Awaitable<P, X extends string> = [X] extends [never]
  ? [keyof P] extends [never]
    ? unknown
    : { readonly "~await": "this query has param() placeholders: run it through .prepare()" }
  : { readonly "~await": "this query reads outer() columns: use it inside exists(), in() or asScalar()" };

/**
 * The result cache: the rows of each query set's (and `select()`'s) first `await`.
 * Later awaits, concurrent ones included, share that run and get a copy of its rows.
 * Builders return new query sets with empty caches, and `.all()` always queries; a
 * failed run isn't kept, so awaiting again retries. `Model.objects` lives as long as
 * the model, so it never caches.
 */
const results = new WeakMap<object, Promise<readonly unknown[]>>();

/** @internal */
export async function cachedRows<T>(owner: object, fetch: () => Promise<T[]>, enabled = true): Promise<T[]> {
  if (!enabled) {
    return fetch();
  }
  let run = results.get(owner) as Promise<readonly T[]> | undefined;
  if (run === undefined) {
    run = fetch();
    results.set(owner, run);
    run.catch(() => {
      if (results.get(owner) === run) {
        results.delete(owner);
      }
    });
  }
  return [...(await run)];
}

type Last<H extends readonly Hop[]> = H extends readonly [...unknown[], infer L extends Hop] ? L : never;

type Wrap<K extends HopKind, T, Plain extends boolean> = K extends "one"
  ? T
  : K extends "opt"
    ? T | null
    : K extends "list"
      ? readonly T[]
      : Plain extends true
        ? readonly T[]
        : { readonly cached: readonly T[] };

/**
 * What loading the relations of path `H` adds to a row: `Comment.post.author` gives
 * `{ post: Post & { author: User } }`; a to-many hop gives `{ posts: { cached: Post[] } }`
 * (`user.posts.cached`). `Last` replaces the last hop's rows (a relation query set's
 * rows, or a partial row), `Attr` the attribute they go to (a `label()`: a plain array).
 */
export type LoadOf<
  H extends readonly Hop[],
  Last = H extends readonly [...unknown[], infer L extends Hop] ? L["spec"]["row"] : never,
  Attr extends string | undefined = undefined,
  One extends boolean = false,
> = H extends readonly [infer F extends Hop, ...infer Rest extends readonly Hop[]]
  ? Rest extends readonly []
    ? { readonly [K in Attr extends string ? Attr : F["name"]]: One extends true ? Last | null : Wrap<F["kind"], Last, Attr extends string ? true : false> }
    : { readonly [K in F["name"]]: Wrap<F["kind"], F["spec"]["row"] & LoadOf<Rest, Last, Attr, One>, false> }
  : {};

/**
 * A relation query set's relation (`User.posts.objects`): the hops `H` from the root
 * (scope `S`), the `label()` attribute `A` and `one`.
 */
export interface Via<H extends readonly Hop[] = readonly Hop[], A extends string | undefined = string | undefined, O extends boolean = boolean, S extends string = string> {
  readonly hops: H;
  readonly attr: A;
  readonly one: O;
  readonly scope: S;
}

/** `Row` with only the fields `N` of `Data` (the primary key and methods stay). */
type Fields<Row, Data, N> = Omit<Row, Exclude<keyof Data, N>>;

/** The row of the last hop's model with only the field `N`. */
type PartialLast<H extends readonly Hop[], N extends string> = Last<H> extends Hop<string, HopKind, infer T> ? Fields<T["row"], T["data"], N> : never;

type ItemLoad<I> =
  I extends Labeled<infer T, infer A, string, unknown>
    ? { readonly [K in A]: T }
    : I extends Column<unknown, string, infer N, infer H>
    ? H extends readonly [Hop, ...Hop[]]
      ? LoadOf<H, PartialLast<H, N>>
      : {}
    : I extends RelationPath<ModelSpec, string, infer H>
      ? LoadOf<H>
      : I extends { readonly "~qs"?: [unknown, infer Row, unknown, unknown, unknown, infer V] }
        ? V extends Via<infer H, infer A, infer O> ? LoadOf<H, Row, A, O> : never
        : I extends { readonly "~rel"?: [infer Row, unknown, infer V] }
          ? V extends Via<infer H, infer A, infer O> ? LoadOf<H, Row, A, O> : never
          : never;
/** What `load(...C)` adds to a row for its relations. */
export type LoadAll<C extends readonly unknown[]> = UnionToIntersection<{ [K in keyof C]: ItemLoad<C[K]> }[number]>;
type LoadParams<C extends readonly unknown[]> = UnionToIntersection<
  { [K in keyof C]: C[K] extends { readonly "~qs"?: [unknown, unknown, unknown, infer P, unknown, Via] } ? P : C[K] extends { readonly "~rel"?: [unknown, infer P, Via] } ? P : {} }[number]
>;
/** The names of the root model's own columns among `C`. */
export type RootNames<C extends readonly unknown[]> = { [K in keyof C]: C[K] extends Column<unknown, string, infer N, readonly []> ? N : never }[number];
/** `R` narrowed to the root fields `N` (or widened by them, when `R` is partial already). */
export type Narrow<R, M extends ModelSpec, N> = [N] extends [never]
  ? R
  : keyof M["data"] extends keyof R
    ? Fields<R, M["data"], N>
    : R & Pick<M["data"], N & keyof M["data"]>;

/** The shape additive instance loading adds without narrowing existing fields. */
export type InstanceLoaded<M extends ModelSpec, R, C extends readonly unknown[]> =
  R & LoadAll<C> & Pick<M["data"], Extract<RootNames<C>, keyof M["data"]>>;

/** What `load()` takes: a column, a relation path, a relation query set or a labeled expression of model `M` (and of the joined CTEs `S`). */
export type LoadItem<M extends ModelSpec, S extends string = never> =
  | Column<unknown, M["name"] | Many, string, readonly Hop[]>
  | RelationPath<ModelSpec, M["name"] | Many, readonly Hop[]>
  | Labeled<unknown, string, M["name"] | Many | S, unknown>
  // Compare relation metadata only; result modifiers do not change load eligibility.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any -- `any`, not a contextual type the label literal would widen to
  | Pick<QuerySet<any, any, string, any, never, Via<any, any, any, M["name"] | Many>>, "~qs" | "meta" | "state">
  // A labeled `select()` of a relation query set: its rows go to the label.
  | { readonly "~rel"?: [unknown, unknown, Via<any, string, any, M["name"] | Many>] };

/** Columns of model `M` (the root of its queries). */
export type OwnColumn<M extends ModelSpec> = Column<unknown, M["name"]>;

export interface LockOptions {
  /** `FOR UPDATE` (the default); `false`: `FOR SHARE`. */
  readonly exclusive?: boolean;
  /** Throw `LockNotAvailable` instead of waiting for rows locked by others. */
  readonly nowait?: boolean;
  /** Leave out rows locked by others (job queues). */
  readonly skipLocked?: boolean;
}

/**
 * `onConflict(columns, options)`: rows that hit the unique constraint on `columns`.
 * `update: false` keeps the existing row (`DO NOTHING`). `update: true` updates it:
 * `updateFields` copy the proposed values, `updateValues` set plain values or
 * expressions such as `{ views: Post.views.add(excluded(Post.views)) }`. With neither,
 * every field given to the insert except the conflict columns is overwritten, but not a
 * field whose write assignment drops it from the upsert. The update also runs the upsert
 * write assignments of the model unless the call sets their fields.
 */
export interface OnConflictOptions<M extends ModelSpec, U extends boolean = boolean> {
  readonly update: U;
  readonly updateFields?: readonly OwnColumn<M>[];
  readonly updateValues?: M["update"];
  /**
   * The unique index, or the list of unique indexes, of the model on exactly these columns:
   * `Task.indexes.task_one_open`. Its schema predicate goes into the conflict target
   * (`ON CONFLICT (...) WHERE ...`). The conflict still fires for any unique index it
   * covers: `index` supplies the predicate, it does not select one index. Without it, the one
   * unique schema index with exactly these plain columns gives the predicate. If any matching
   * index has no predicate, no predicate is sent; two or more matching indexes that are all
   * partial reject with QueryError. A list works on Postgres only.
   */
  readonly index?: IndexRef<M["name"]> | readonly IndexRef<M["name"]>[];
}

/** A checked single-row insert (`QuerySet.prepareInsert`). */
export interface PreparedInsert<M extends ModelSpec> {
  /** Inserts `values` (by default the checked values) and gives the new instance, with the
   * model fields `fields` (by default the default selection). */
  execute(values?: M["insert"], fields?: readonly string[]): Promise<M["row"]>;
}

/** A checked update (`QuerySet.prepareUpdate`). */
export interface PreparedUpdate<M extends ModelSpec> {
  /** The filters pin one row by a non-null primary key or unique field. */
  readonly unique: boolean;
  /** Updates to `values` (by default the checked values); `returning` gives the rows, with
   * the model fields `fields` (by default the default selection). */
  execute(values?: M["update"], options?: { readonly returning?: boolean; readonly fields?: readonly string[] | undefined }): Promise<number | M["row"][]>;
}

/** `insertMany`: rows per statement. By default as many as fit in the parameter limit;
 * the statements run in one transaction. */
export interface BatchOptions {
  readonly batchSize?: number;
}

/** `insertMany(rows, { copy: true })`: a Postgres `COPY`. */
export interface CopyOptions {
  readonly copy: true;
}

// -- load -----------------------------------------------------------------------------------------

/** @internal One relation loaded by an `IN (...)` query: its rows fill the relation, or the
 * attribute `toAttr` (a `label()`), with `queryset` filtering, ordering and slicing them per parent. */
export interface PrefetchItem {
  readonly path: RelationPath<ModelSpec, string, readonly Hop[]>;
  readonly queryset: QuerySet<ModelSpec, unknown, string, unknown, never> | undefined;
  readonly toAttr: string | undefined;
  readonly one: boolean;
}

/** @internal A labeled `select()` of a relation query set, as `load()` takes it. */
export interface RelationSelect {
  relationSet(): QuerySet<ModelSpec, unknown, string, unknown, never>;
}

/** `Select` has no runtime import here (select.ts imports this module), so the method marks it. */
function isRelationSelect(item: unknown): item is RelationSelect {
  return typeof item === "object" && item !== null && typeof (item as { relationSet?: unknown }).relationSet === "function";
}

/** @internal */
export type LoadEntry = Column<unknown, string> | RelationPath<ModelSpec, string, readonly Hop[]> | QuerySet<ModelSpec, unknown, string, unknown, never> | Labeled<unknown>;

function loadPath(item: LoadEntry): readonly string[] {
  return item instanceof Labeled ? [] : item instanceof Column ? item.path : item instanceof QuerySet ? item.state.via![PATH].path : item[PATH].path;
}

function toMany(meta: ModelMeta, hops: readonly string[]): boolean {
  for (const hop of hops) {
    const rel = meta.relationByIr.get(hop)!;
    if (rel.kind === "hasMany" || rel.kind === "manyToMany" || rel.kind === "linkedMany" || rel.kind === "union") return true;
    meta = meta.registry.get(rel.target);
  }
  return false;
}

/** The path of `p` after its first hop, rooted at that hop's model. */
function restOf(p: RelationPath<ModelSpec, string, readonly Hop[]>, root: ModelMeta): RelationPath<ModelSpec, string, readonly Hop[]> {
  const s = p[PATH];
  const rest = Object.create(Object.getPrototypeOf(p) as object) as Record<PropertyKey, unknown>;
  rest[PATH] = { root, path: s.path.slice(1), names: s.names.slice(1), target: s.target } satisfies PathState;
  return rest as never;
}

interface Derived {
  readonly own: string[];
  readonly related: (readonly string[])[];
  readonly relatedFields: { readonly path: readonly string[]; readonly fields: readonly string[]; readonly with_default_fields?: true }[];
  readonly prefetch: PrefetchItem[];
}

/**
 * The model's own fields, joined paths, fields of partial joined models and `IN (...)`
 * loads for `load(...loads)`. Items under one first hop share a strategy: a join, unless
 * one of them needs a query (a to-many hop, a relation query set that filters, orders,
 * slices, labels or loads); `byQuery` gives every hop a query.
 */
function derive(meta: ModelMeta, loads: readonly LoadEntry[], byQuery = false): Derived {
  const own: string[] = [];
  const groups = new Map<string, LoadEntry[]>();
  for (const item of loads) {
    if (item instanceof Labeled) continue;
    const hops = loadPath(item);
    if (!hops.length) {
      own.push(...irNames((item as Column<unknown, string>).field));
      continue;
    }
    const group = groups.get(hops[0]!) ?? [];
    group.push(item);
    groups.set(hops[0]!, group);
  }
  const related: (readonly string[])[] = [];
  const fields = new Map<string, { path: readonly string[]; fields: string[] }>();
  const whole = new Set<string>();
  const prefetch: PrefetchItem[] = [];
  const has = (p: readonly string[]): boolean => related.some((r) => r.length === p.length && r.every((h, i) => h === p[i]));
  for (const [hop, entries] of groups) {
    const rel = meta.relationByIr.get(hop);
    if (!rel) {
      const union = meta.relationByIr.get(hop.split("#", 1)[0]!);
      if (union?.kind === "union") throw new QueryError(`load() needs the whole union relation ${meta.name}.${union.name}`);
      throw new QueryError(`${meta.name} has no relation ${hop}`);
    }
    if (rel.kind === "union") {
      const path = entries[0];
      if (entries.some((item) => !(item instanceof RelationPath) || loadPath(item).length !== 1) || !(path instanceof RelationPath)) {
        throw new QueryError(`load() needs the whole union relation ${meta.name}.${rel.name}`);
      }
      prefetch.push({ path, queryset: undefined, toAttr: undefined, one: false });
      continue;
    }
    const joined = !byQuery && !entries.some((i) => toMany(meta, loadPath(i)) || (i instanceof QuerySet && !i.plainRelation()));
    if (joined) {
      for (const item of entries) {
        const hops = loadPath(item);
        for (let i = 1; i <= hops.length; i++) if (!has(hops.slice(0, i))) related.push(hops.slice(0, i));
        if (item instanceof Column) {
          const entry = fields.get(hops.join(".")) ?? { path: hops, fields: [] };
          for (const ir of irNames(item.field)) if (!entry.fields.includes(ir)) entry.fields.push(ir);
          fields.set(hops.join("."), entry);
        } else {
          whole.add(hops.join("."));
        }
      }
      continue;
    }
    const target = meta.registry.get(rel.target);
    const path = (meta.model as unknown as Record<string, RelationPath<ModelSpec, string, readonly Hop[]>>)[rel.name]!;
    // a bare path (or a plain query set) asks for the normal selection; named columns add to it
    const bare = entries.some((i) => loadPath(i).length === 1 && (i instanceof QuerySet ? i.fullSelection() : !(i instanceof Column)));
    let base: QuerySet<ModelSpec, unknown, string, unknown, never> | undefined;
    const inner: LoadEntry[] = [];
    let plain = false;
    for (const item of entries) {
      const rest = loadPath(item).slice(1);
      if (item instanceof QuerySet && !rest.length && item.state.label !== undefined) {
        prefetch.push({ path, queryset: item, toAttr: item.state.label, one: item.state.one ?? false });
        continue;
      }
      plain = true;
      if (item instanceof QuerySet) {
        if (rest.length) inner.push(item.withVia(restOf(item.state.via!, target)));
        else if (base && base !== item && !(base.plainRelation() && item.plainRelation())) throw new QueryError(`${String(path)} is loaded twice with different query sets; label() one of them`);
        else base = item;
      } else if (item instanceof Column) {
        if (!inner.some((c) => c instanceof Column && c.field === item.field && c.path.join(".") === rest.join("."))) {
          inner.push(columnOf(target, rest, item.field, item.text));
        }
      } else if (rest.length) {
        inner.push(restOf(item as RelationPath<ModelSpec, string, readonly Hop[]>, target));
      }
    }
    if (base && (base.state.filters.length || base.state.order.length || base.state.limit !== undefined || base.state.offset !== undefined || base.state.withoutDefaults)) {
      if (entries.some((item) => item instanceof RelationPath || item instanceof Column)) {
        throw new QueryError(
          `${String(path)} has a column or path beside a query set that changes its rows; put the columns in the set's own .load() or label() the set`,
        );
      }
    }
    if (plain) {
      let qs = base ?? (target.objects as QuerySet<ModelSpec, unknown, string, unknown, never>);
      if (base) {
        const owned = (base.state.loads ?? []).filter((i) => i instanceof Column && !i.path.length).map((i) => (i as Column<unknown, string>).field.ir);
        for (let i = inner.length - 1; i >= 0; i--) {
          const c = inner[i]!;
          if (c instanceof Column && !c.path.length && owned.includes(c.field.ir)) inner.splice(i, 1);
        }
      }
      if (inner.length) qs = (qs.load as (...i: unknown[]) => typeof qs)(...inner);
      if (bare && qs.state.modelFields !== undefined) qs = qs.withDefaultFields();
      prefetch.push({ path, queryset: qs, toAttr: undefined, one: false });
    }
  }
  const relatedFields = [...fields.entries()].map(([k, v]) => (whole.has(k) ? { ...v, with_default_fields: true as const } : v));
  return { own, related, relatedFields, prefetch };
}

interface PrefetchNode {
  relation: string;
  attr: string;
  qs: QuerySet<ModelSpec, unknown, string, unknown, never> | undefined;
  one: boolean;
  children: [string[], PrefetchItem][];
}

/** Nodes by attribute: paths sharing a prefix share its node, so `User.posts.comments`
 * nests under `User.posts`. Hops are IR relation names. */
function prefetchTree(
  meta: ModelMeta,
  items: Iterable<[string[], PrefetchItem]>,
): Map<string, PrefetchNode> {
  const nodes = new Map<string, PrefetchNode>();
  for (const [hops, p] of items) {
    const hop = hops[0]!;
    const rel = meta.relationByIr.get(hop);
    if (!rel) {
      throw new QueryError(`${meta.name} has no relation ${JSON.stringify(hop)}`);
    }
    if (hops.length === 1 && p.toAttr !== undefined && (meta.fields.has(p.toAttr) || meta.relations.has(p.toAttr) || meta.fieldByIr.has(p.toAttr) || meta.relationByIr.has(p.toAttr) || p.toAttr in meta.Row.prototype)) {
      throw new QueryError(`label ${JSON.stringify(p.toAttr)} is a field, relation or member of ${meta.name}`);
    }
    const attr = hops.length === 1 ? (p.toAttr ?? hop) : hop;
    let node = nodes.get(attr);
    if (!node) {
      node = { relation: hop, attr, qs: undefined, one: false, children: [] };
      nodes.set(attr, node);
    } else if (node.relation !== hop) {
      throw new QueryError(`load() stores ${meta.name}.${node.relation} and .${hop} both in ${JSON.stringify(attr)}`);
    }
    if (hops.length === 1) {
      node.one ||= p.one;
      if (p.queryset) {
        if (node.qs && node.qs !== p.queryset && !(node.qs.plainRelation() && p.queryset.plainRelation())) {
          throw new QueryError(`${String(p.path)} is loaded twice with different query sets; label() one of them`);
        }
        node.qs = p.queryset;
      }
    } else {
      node.children.push([hops.slice(1), p]);
    }
  }
  return nodes;
}

function prefetchIr(
  meta: ModelMeta,
  items: Iterable<[string[], PrefetchItem]>,
  params: unknown[],
): IR[] {
  const out: IR[] = [];
  for (const node of prefetchTree(meta, items).values()) {
    const target = meta.registry.get(meta.relationByIr.get(node.relation)!.target);
    const qs = node.qs ?? target.objects;
    const children: [string[], PrefetchItem][] = [
      ...qs.state.prefetch.map((p) => [[...p.path[PATH].path], p] as [string[], typeof p]),
      ...node.children,
    ];
    const rows = qs.state.rows;
    const [ir, ctx] = rows ? rows.relationIr(params) : qs.queryIr("select", params, undefined, undefined, false);
    if (rows) ir["names"] = rows.items.map(([name]) => name);
    if (children.length) {
      ir["prefetch"] = prefetchIr(target, children, params);
    }
    ctx.finish(ir);
    delete ir["op"];
    ir["relation"] = node.relation;
    if (node.attr !== node.relation) {
      ir["attr"] = node.attr;
    }
    if (node.one) ir["one"] = true;
    out.push(ir);
  }
  return out;
}

// -- query sets -----------------------------------------------------------------------------------

/** The methods a model's query-set class (`useQuerySet`) adds, from `M["queries"]`. */
export type QueriesOf<M extends ModelSpec> = M extends { readonly queries: infer Q } ? Omit<Q, keyof QuerySet<ModelSpec>> : {};

/** A query set of `M` with the methods of its query-set class: what builder methods give. */
export type QuerySetOf<M extends ModelSpec, R = M["row"], S extends string = M["name"], P = {}, X extends string = never, V = null> =
  QuerySet<M, R, S, P, X, V> & QueriesOf<M>;

let makeBound: (qs: QuerySet<ModelSpec>, objs: readonly object[]) => unknown;
/** @internal bound.ts registers the constructor (it imports this module, not the other way round). */
export function registerBound(make: typeof makeBound): void { makeBound = make; }

/** @internal The non-null result view of a required query. */
export interface RequiredQuery { readonly "~required": true }
export type RequiredResult<Q, R> = Q extends RequiredQuery ? R : R | null;
export type PreserveRequired<Q, T> = T & Pick<Q, Extract<keyof Q, "~required">>;

/** @internal The state of a query set; copied, never changed. */
export interface QueryState {
  readonly required?: boolean;
  readonly modelHelpers?: readonly string[];
  readonly withoutDefaults: boolean | readonly string[];
  /** Skip the root model's default filter only: `of()` sets it, joined and aggregated targets keep theirs. */
  readonly withoutRootFilter?: boolean;
  /** `all()` marked this set: `update()` and `delete()` may write every row. */
  readonly everyRow?: boolean;
  readonly withoutRelated: boolean;
  readonly modelFields: readonly string[] | undefined;
  /** `modelFields` adds to the model's default selection (a bare path beside columns). */
  readonly withDefaultFields?: boolean;
  /** `load()` through to-one paths: the fields of each partial joined model, IR names. */
  readonly relatedFields?: readonly { readonly path: readonly string[]; readonly fields: readonly string[]; readonly with_default_fields?: true }[];
  readonly filters: readonly Node[];
  readonly order: readonly Ordering<string, unknown>[];
  readonly limit: number | ParamRef<string> | undefined;
  readonly offset: number | ParamRef<string> | undefined;
  /** Which of `limit`, `offset` and `slice` were applied; a second cut of one kind throws. */
  readonly cuts?: readonly string[];
  /** Joined paths, IR relation names, prefixes first. */
  readonly related: readonly (readonly string[])[];
  readonly prefetch: readonly PrefetchItem[];
  /** What `load()` was given; `modelFields`, `related`, `relatedFields` and `prefetch` derive from it. */
  readonly loads?: readonly LoadEntry[];
  /** A relation query set (`User.posts.objects`): its relation, label and strategy. */
  readonly via?: RelationPath<ModelSpec, string, readonly Hop[]>;
  readonly label?: string;
  /** The labeled `select()` of a relation query set: `load()` gives each parent its rows. */
  readonly rows?: Select<ModelSpec, object, string, unknown, string, unknown>;
  readonly one?: boolean;
  readonly asPrefetch?: boolean;
  readonly lock: { exclusive: boolean; nowait: boolean; skip_locked: boolean } | undefined;
  readonly db: Database | undefined;
  readonly from: Cte<string, unknown, ModelSpec | null> | undefined;
  readonly joins: readonly [Cte<string, unknown, ModelSpec | null>, Node, boolean][];
}

const EMPTY: QueryState = {
  withoutDefaults: false,
  withoutRelated: false,
  modelFields: undefined,
  filters: [],
  order: [],
  limit: undefined,
  offset: undefined,
  related: [],
  prefetch: [],
  lock: undefined,
  db: undefined,
  from: undefined,
  joins: [],
};

/** Whether the query or a relation query set it loads locks rows. */
function locks(state: QueryState): boolean {
  return state.lock !== undefined || state.prefetch.some((p) => p.queryset !== undefined && locks(p.queryset.state));
}

/** @internal */
export function checkRunnable(meta: ModelMeta, state: QueryState): void {
  if (locks(state)) {
    const db = resolve(state.db);
    if (db.tx() === null) {
      throw new TransactionRequired(
        "lock() outside a transaction would release the locks as soon as the query ends; run it inside `db.transaction(...)`",
      );
    }
  }
  void meta;
}

/** `cuts` plus `kind` (`limit`, `offset`, `slice`); throws when the query already has a cut that `kind` would replace. `noun` names the query in the error. */
export function addCut(cuts: readonly string[], kind: string, noun: string): readonly string[] {
  if (cuts.includes(kind) || cuts.includes("slice") || (kind === "slice" && cuts.length)) {
    const named = cuts.map((c) => `${c === "offset" ? "an" : "a"} ${c}`).join(" and ");
    throw new QueryError(`${kind}() can't be applied to a ${noun} that already has ${named}; use one limit() and one offset(), or a single slice(); to change or clear a limit or offset, build a new ${noun}`);
  }
  return [...cuts, kind];
}

/**
 * A query over one model. Every builder method returns a new query set; nothing runs
 * until a terminal method is called (`all()`, `first()`, `count()`, `update()`, ...).
 *
 * Filters are expressions over the model's columns and relation paths:
 *
 * ```ts
 * await User.objects.filter(User.posts.createdAt.lt(yesterday)).all();
 * ```
 *
 * Conditions inside one `filter()` call that go through the same to-many relation must
 * hold for the same related row; separate `filter()` calls are independent.
 *
 * Type parameters: `M` the model, `R` the rows it gives (with loaded relations), `S` the
 * sources its expressions may read, `P` its `param()` placeholders, `X` the enclosing
 * queries it reads with `outer()`, `V` the relation of a relation query set (`Via`).
 */
export class QuerySet<M extends ModelSpec, R = M["row"], S extends string = M["name"], P = {}, X extends string = never, V = null>
  implements Subquery
{
  /** @internal */
  declare readonly "~exists"?: [X, P];
  /** @internal */
  declare readonly "~qs"?: [M, R, S, P, X, V];

  /** @internal */
  constructor(
    readonly meta: ModelMeta,
    /** @internal */
    readonly state: QueryState = EMPTY,
  ) {}

  /** @internal */
  protected clone(changes: Partial<QueryState>): this {
    const o = Object.create(Object.getPrototypeOf(this) as object) as this;
    Object.assign(o, this, { state: { ...this.state, ...changes } });
    return o;
  }

  /** Require at least one result from row reads; leave the original query unchanged. */
  require(): this & RequiredQuery {
    return this.clone({ required: true }) as this & RequiredQuery;
  }

  /** @internal The query's source in IR (`ModelMeta`, or a CTE for `cte.select()`). */
  protected source(): Source {
    return this.meta;
  }

  /** @internal */
  protected rootName(): string {
    return this.meta.label;
  }

  // -- building -------------------------------------------------------------------------------

  /** @internal Preserve an exact public shape, including zero fields. */
  onlyFields(names: readonly string[]): this { return this.clone({ modelFields: names }); }

  /** Bypass schema filter, selection and loading defaults; keep caller filters. */
  withoutDefaults(...names: DefaultNames<M>[]): this {
    if (!names.length || this.state.withoutDefaults === true) return this.clone({ withoutDefaults: true });
    const previous = Array.isArray(this.state.withoutDefaults) ? this.state.withoutDefaults : [];
    return this.clone({ withoutDefaults: [...new Set([...previous, ...names])] });
  }

  /** Clears the default joins and the joins `load()` asked for; relations loaded by
   * `IN (...)` query stay. */
  withoutRelated(): this {
    const joined = new Set(this.state.related.map((p) => p[0]));
    const loads = (this.state.loads ?? []).filter((i) => !joined.has(loadPath(i)[0]!));
    return this.clone({ withoutRelated: true, loads }).derived();
  }

  /**
   * Chooses what the model instances carry; the rows' type follows:
   *
   * ```ts
   * Post.objects.load(Post.title)                    // partial posts: Pick of title (and pk)
   * Post.objects.load(Post.author)                   // post.author, by a join
   * Post.objects.load(Post.author.name)              // a partial post.author
   * User.objects.load(User.posts.comments)           // by IN (...) queries: user.posts.cached
   * User.objects.load(User.posts.objects.filter(Post.published).orderBy(Post.views.desc()).limit(3))
   * User.objects.load(User.posts.objects.limit(3).label("topPosts"))   // user.topPosts: Post[]
   * ```
   *
   * A column of the model makes its instances partial: they hold the named fields (and,
   * hidden, the primary key and relation keys); reading another field throws `NotLoaded`
   * past a cast. A related model is partial in the same way when a column of it is named
   * and no bare path ends at it. Without a column of the model, its instances keep their
   * normal selection.
   *
   * To-one relations are joined; a path with a to-many hop is loaded with one `IN (...)`
   * query per relation level. A relation query set (`User.posts.objects`) filters, orders
   * and slices the related rows (a slice applies per parent), loads its own items with
   * `.load()`, and goes to the relation, or to the plain attribute `.label(name)`
   * (`at(n).label(name)`: one row or `null`). `.asPrefetch()` loads a to-one relation
   * by `IN (...)` query instead of a join.
   *
   * Relation query sets run only inside `load()`; standalone reads and writes
   * raise `TypeError`. Label a filtered, ordered or sliced set when also loading
   * a path or column through that relation, or put the columns in the set's own `.load()`.
   * A bare path gives the normal selection united with the columns named beside it.
   *
   * A labeled expression of the row sets the attribute on each object: a relation aggregate
   * (`func.count(Post.comments).label("n")`), arithmetic (`Post.views.mul(2).label("double")`), a
   * window function that keeps one row per object (`func.count().over({ partitionBy: Post.authorId }).label("authorPosts")`)
   * or a column of a joined CTE (`join()`). An aggregate that merges rows is an error.
   *
   * Calls add up. `load()` without items gives full instances again (it bypasses a
   * default selection).
   */
  load(): PreserveRequired<this, QuerySetOf<M, R & M["row"], S, P, X, V>>;
  load<const C extends readonly LoadItem<M, S>[]>(...items: C): PreserveRequired<this, QuerySetOf<M, Narrow<R, M, RootNames<C>> & LoadAll<C>, S, P & LoadParams<C>, X, V>>;
  load(...items: readonly (LoadEntry | RelationSelect)[]): unknown {
    const loads = this.state.loads ?? [];
    if (!items.length) {
      const kept = loads.filter((i) => !(i instanceof Column && !i.path.length));
      return this.clone({ loads: kept, modelFields: this.meta.fieldList.map((f) => f.ir) }).derived();
    }
    const entries = items.map((item) => (isRelationSelect(item) ? item.relationSet() : item));
    const own: string[] = [];
    for (const item of entries) {
      if (item instanceof Labeled) {
        const inner = item.expr;
        if (inner instanceof Func && inner.rel) this.checkPath(inner.rel);
      } else if (item instanceof Expression && !(item instanceof Column)) {
        throw new TypeError(`load() needs a label for an expression: ${String(item)}.label(name)`);
      } else if (item instanceof QuerySet) {
        if (!item.state.via) throw new TypeError(`load() takes a relation query set such as ${this.meta.name}.<relation>.objects, not ${item.meta.name}.objects`);
        this.checkPath(item.state.via);
      } else if (item instanceof OneRowQuery) {
        throw new TypeError("a one-row query in load() needs .label(name)");
      } else if (item instanceof Column && item.root === this.meta) {
        noAlias(item);
        if (!item.path.length) own.push(...irNames(item.field));
      } else if (item instanceof RelationPath && !(item instanceof Column)) {
        this.checkPath(item);
      } else {
        throw new TypeError(`load() takes columns, relations and relation query sets of ${this.meta.name}, got ${String(item)}`);
      }
    }
    if (new Set(own).size !== own.length) throw new TypeError("duplicate model field");
    return this.clone({ loads: [...loads, ...entries] }).derived();
  }

  /** @internal `modelFields`, `related`, `relatedFields` and `prefetch` from `loads`. */
  derived(): this {
    const d = derive(this.meta, this.state.loads ?? []);
    const modelFields = d.own.length ? [...new Set(d.own)] : this.state.modelFields;
    const tree = prefetchTree(this.meta, d.prefetch.map((p) => [[...p.path[PATH].path], p])); // validates
    this.checkAnnotations(tree);
    return this.clone({ modelFields, related: d.related, relatedFields: d.relatedFields, prefetch: d.prefetch });
  }

  /** @internal The labeled expressions of `load()`. */
  annotations(): Labeled<unknown>[] {
    return (this.state.loads ?? []).filter((i): i is Labeled<unknown> => i instanceof Labeled);
  }

  private checkAnnotations(tree: Map<string, PrefetchNode>): void {
    const meta = this.meta;
    const seen = new Set<string>();
    for (const { name } of this.annotations()) {
      if (meta.fields.has(name) || meta.relations.has(name) || meta.fieldByIr.has(name) || meta.relationByIr.has(name) || name in meta.Row.prototype) {
        throw new QueryError(`label ${JSON.stringify(name)} is a field, relation or member of ${meta.name}`);
      }
      if (seen.has(name) || tree.has(name)) throw new QueryError(`load() stores ${meta.name}.${JSON.stringify(name)} twice`);
      seen.add(name);
    }
  }

  /** Stores related rows in a plain array attribute; use `at(n).label(name)` for one row. */
  label<const A extends string>(
    name: A,
  ): PreserveRequired<this, QuerySetOf<M, R, S, P, X, V extends Via<infer H, string | undefined, infer O, infer S0> ? Via<H, A, O, S0> : never>> {
    this.bound("label");
    if (typeof name !== "string" || !/^[A-Za-z$][\w$]*$/.test(name)) {
      throw new TypeError(`label ${JSON.stringify(name)} must be an identifier not starting with '_'`);
    }
    return this.clone({ label: name }) as never;
  }

  /** @internal This relation query set, giving the rows of `rows` under `label`. */
  withRows(rows: Select<ModelSpec, object, string, unknown, string, unknown>, label: string): this {
    return this.clone({ rows, label });
  }

  /** Loads this relation with an `IN (...)` query instead of a join; the rows are the same. */
  asPrefetch(): PreserveRequired<this, QuerySetOf<M, R, S, P, X, V>> {
    this.bound("asPrefetch");
    return this.clone({ asPrefetch: true }) as never;
  }

  private bound(method: string): void {
    if (!this.state.via) throw new TypeError(`${method}() applies to a relation query set such as User.posts.objects, not to ${this.meta.name}.objects`);
  }

  /** @internal A relation query set (`User.posts.objects`). */
  withVia(via: RelationPath<ModelSpec, string, readonly Hop[]>): this {
    return this.clone({ via });
  }

  /** @internal The normal selection plus nested loads: drops the set's own columns. */
  withDefaultFields(): this { return this.clone({ withDefaultFields: true }); }

  /** @internal An unlabeled set that loads the target's normal selection and nothing else of its own. */
  fullSelection(): boolean {
    const s = this.state;
    if (s.label !== undefined || s.loads?.length) return false;
    const all = this.meta.fieldList.map((f) => f.ir);
    return s.modelFields === undefined || (s.modelFields.length === all.length && s.modelFields.every((f, i) => f === all[i]));
  }

  /** @internal */
  withPrefetch(prefetch: readonly PrefetchItem[]): this {
    return this.clone({ prefetch });
  }

  /** @internal A relation query set that asks for nothing a join can't give. */
  plainRelation(): boolean {
    const s = this.state;
    return !(
      s.filters.length || s.order.length || s.limit !== undefined || s.offset !== undefined || s.loads?.length || s.modelFields !== undefined
      || s.label !== undefined || s.asPrefetch || s.lock || s.withoutDefaults || s.withoutRelated || s.from || s.joins.length
    );
  }

  /**
   * A query set bound to `objs` (one object, or an iterable of objects of this model): it
   * is filtered to their primary keys and fills them in place. See {@link BoundQuerySet}.
   * Throws `TypeError` for no objects, objects of another model or without a primary key,
   * and for a query set with order, slice, joins or a source other than the model's table.
   */
  of<B extends M["row"]>(objs: B | Iterable<B>): BoundQuerySetOf<M, B> {
    return makeBound(this.clone({ withoutRootFilter: true }) as never, typeof objs === "object" && objs !== null && Symbol.iterator in objs ? [...(objs as Iterable<B>)] : [objs]) as never;
  }

  /** Keep rows matching all `conditions`. */
  filter<const C extends readonly Expression<boolean | null, Allowed<S>, unknown>[]>(
    ...conditions: C
  ): PreserveRequired<this, QuerySetOf<M, R, S, P & ParamsOfAll<C>, X | OuterRefs<ScopesOf<C>, S>, V>> {
    if (!conditions.length) {
      return this as never;
    }
    const condition = resolveNullRule(and(...conditions));
    return this.clone({ filters: [...this.state.filters, condition] }) as never;
  }

  /**
   * The rows of this query set or of `other`: one query set whose filter is `(filters of
   * this) OR (filters of other)`; the rest (order, loading, `using`) comes from this one.
   * `other` sets nothing but filters, neither is sliced, and each has at most one
   * `filter()`/`exclude()` call: conditions of one call through a to-many relation hold
   * for one related row, so two calls can't be joined.
   * A relation set on the left gives a plain query set; a custom class takes its state from the left side.
   */
  or<P2, X2 extends string>(other: QuerySet<M, unknown, S, P2, X2>): PreserveRequired<this, QuerySetOf<M, R, S, P & P2, X | X2, V>> {
    if (!(other instanceof QuerySet) || other.meta !== this.meta) throw new TypeError(`or() combines query sets of ${this.meta.name}`);
    for (const side of [this, other]) {
      const qs = side.state;
      if (qs.limit !== undefined || qs.offset !== undefined) throw new QueryError("or() can't combine a sliced query set");
      if (qs.filters.length > 1) {
        const name = (side as { relation?: RelationMeta }).relation?.name;
        throw new QueryError(`or() needs one filter() call per side${name ? ` (${name}: write filter(a.or(b)))` : ""}; put the conditions in one call`);
      }
    }
    for (const [key, value] of Object.entries(other.state) as [keyof QueryState, unknown][]) {
      const base = EMPTY[key];
      const empty = Array.isArray(value) && !value.length && (base === undefined || Array.isArray(base));
      if (key !== "filters" && key !== "everyRow" && value !== base && !empty) throw new QueryError(`or() takes filters only from the other query set, which also sets ${key}`);
    }
    const { relation: _relation, instance: _instance, ...own } = this as unknown as Record<string, unknown>;
    const left = Object.assign(new (querySetClass(this.meta))(this.meta, this.state), own) as unknown as this;
    const everyRow = this.state.everyRow === true || other.state.everyRow === true;
    if (!this.state.filters.length || !other.state.filters.length) return left.clone({ filters: [], everyRow }) as never;
    return left.clone({ filters: [or(this.state.filters[0] as never, other.state.filters[0] as never) as unknown as Node], everyRow }) as never;
  }

  /** Drop rows matching all `conditions`. */
  exclude<const C extends readonly Expression<boolean | null, Allowed<S>, unknown>[]>(
    ...conditions: C
  ): PreserveRequired<this, QuerySetOf<M, R, S, P & ParamsOfAll<C>, X | OuterRefs<ScopesOf<C>, S>, V>> {
    if (!conditions.length) {
      return this as never;
    }
    return this.clone({ filters: [...this.state.filters, not(and(...conditions))] }) as never;
  }

  /** Replace the ordering: `orderBy(Post.createdAt.desc(), Post.id)`, or by field name
   * with `-` for descending: `orderBy("-createdAt", "id")`. Columns through to-one
   * relations are joined. */
  orderBy<const C extends readonly (Expression<unknown, AllowedOne<S>, unknown> | Ordering<AllowedOne<S>, unknown> | FieldOrder<M>)[]>(
    ...items: C
  ): PreserveRequired<this, QuerySetOf<M, R, S, P & ParamsOfAll<C>, X | OuterRefs<ScopesOf<C>, S>, V>> {
    const named = items.map((i) => {
      if (typeof i !== "string") return i;
      const column = this.meta.column(this.meta.field(i.startsWith("-") ? i.slice(1) : i));
      return i.startsWith("-") ? column.desc() : column.asc();
    });
    return this.clone({ order: orderings(named) }) as never;
  }

  /** At most `n` rows; `n` may be a `param()` in a prepared query. */
  limit<N extends string>(n: ParamRef<N>): PreserveRequired<this, QuerySetOf<M, R, S, P & ParamValues<N, number | bigint>, X, V>>;
  limit(n: number | null): PreserveRequired<this, QuerySetOf<M, R, S, P, X, V>>;
  limit(n: number | null | ParamRef<string>): unknown {
    return this.clone({ limit: count(n, "limit"), cuts: this.cut("limit") });
  }

  /** Skip `n` rows; `n` may be a `param()` in a prepared query. */
  offset<N extends string>(n: ParamRef<N>): PreserveRequired<this, QuerySetOf<M, R, S, P & ParamValues<N, number | bigint>, X, V>>;
  offset(n: number | null): PreserveRequired<this, QuerySetOf<M, R, S, P, X, V>>;
  offset(n: number | null | ParamRef<string>): unknown {
    const v = count(n, "offset");
    return this.clone({ offset: v === 0 ? undefined : v, cuts: this.cut("offset") });
  }

  private cut(kind: string): readonly string[] {
    return addCut(this.state.cuts ?? [], kind, "query set");
  }

  private noCuts(what: string): void {
    if (this.state.cuts?.length) {
      throw new QueryError(`${what} can't be used on a query set with a limit, offset or slice; use at(n) to read the n-th row`);
    }
  }

  /** Rows `start` (inclusive) to `end` (exclusive) of the current ordering, like
   * `Array.slice`: `slice(10, 20)` is `offset(10).limit(10)`. Non-negative only. */
  slice(start: number, end?: number): PreserveRequired<this, QuerySetOf<M, R, S, P, X, V>> {
    const cuts = this.cut("slice");
    if (!Number.isInteger(start) || start < 0 || (end !== undefined && (!Number.isInteger(end) || end < 0))) {
      throw new RangeError("slice() takes non-negative integers");
    }
    return this.clone({ offset: start || undefined, limit: end === undefined ? undefined : Math.max(end - start, 0), cuts }) as never;
  }

  /**
   * Locks the rows this query reads until the transaction ends: `FOR UPDATE`, or
   * `FOR SHARE` with `exclusive: false`. Only this model's rows are locked, and the rows of a
   * relation query set given to `load()` when it has its own `lock()`
   * (`User.objects.lock().load(User.posts.objects.lock())`); rows a `load()` joins stay unlocked.
   * A locked relation query set can't be sliced. Must run inside `db.transaction()`.
   */
  lock(options: LockOptions & ({ readonly nowait?: false } | { readonly skipLocked?: false }) = {}): PreserveRequired<this, QuerySetOf<M, R, S, P, X, V>> {
    const { exclusive = true, nowait = false, skipLocked = false } = options as LockOptions;
    if (nowait && skipLocked) {
      throw new TypeError("lock() takes nowait or skipLocked, not both");
    }
    return this.clone({ lock: { exclusive, nowait, skip_locked: skipLocked } }) as never;
  }

  /** Run on `db` instead of the default database. `"primary"` sends reads of this query
   * set to the primary of its database (the default one, resolved now), not to a replica. */
  using(db: Database | "primary" | undefined): this {
    if (typeof db === "string") {
      if (db !== "primary") {
        throw new TypeError(`using() takes a Database or "primary", got ${JSON.stringify(db)}`);
      }
      return this.clone({ db: resolve(this.state.db).primary });
    }
    return this.clone({ db });
  }

  // -- CTEs -----------------------------------------------------------------------------------

  /**
   * This query as a CTE (`WITH <name> AS (...)`) with the model's columns: read it with
   * `Model.objects.from(cte)`. `recursive` builds the recursive part from the CTE
   * (`WITH RECURSIVE`; `UNION ALL`, or `UNION` with `distinct`).
   */
  cte<const N extends string>(
    name: N,
    options: CteOptions<N, M["data"], P, X> = {},
  ): Cte<N, M["data"], M> {
    this.assertStandalone();
    return makeCte(name, this as never, options as never) as never;
  }

  /**
   * `JOIN <cte> ON <on>` (`LEFT JOIN` with `outer`): the CTE's columns (`cte.c.<name>`)
   * come along with each row, for filters, ordering and `select()`.
   */
  join<N extends string, C, const On extends Expression<boolean | null, Allowed<S | N>, unknown>>(
    cte: Cte<N, C, ModelSpec | null>,
    on: On,
    options: { readonly outer?: boolean } = {},
  ): PreserveRequired<this, QuerySetOf<M, R, S | N, P & ParamsOfAll<[On]>, X | OuterRefs<ScopesOf<[On]>, S | N>, V>> {
    if (!isCte(cte)) {
      throw new TypeError(`join() takes a CTE, got ${String(cte)}`);
    }
    if (this.state.joins.some(([c]) => c === cte) || cte === this.state.from) {
      throw new QueryError(`${cte.name} is already read by this query`);
    }
    return this.clone({ joins: [...this.state.joins, [cte, resolveNullRule(asCondition(on)), options.outer ?? false]] }) as never;
  }

  /**
   * Reads the rows from `cte` instead of the model's table (a subquery in `FROM`). The
   * CTE must have the model's columns; its other columns are `cte.c.<name>`.
   */
  from<N extends string>(cte: Cte<N, unknown, M>): PreserveRequired<this, QuerySetOf<M, R, S | N, P, X, V>> {
    if (!isCte(cte)) {
      throw new TypeError(`from() takes a CTE, got ${String(cte)}`);
    }
    if (cte.model !== this.meta) {
      throw new TypeError(`from(${cte.name}) needs a CTE with the columns of ${this.meta.name}`);
    }
    return this.clone({ from: cte }) as never;
  }

  // -- select ---------------------------------------------------------------------------------

  /**
   * Rows of chosen columns and aggregates instead of instances, keyed like `items`:
   *
   * ```ts
   * await Post.objects.select({ id: Post.id, author: Post.author.name }).all();   // { id: bigint; author: string }[]
   * await User.objects.select({ user: User, posts: func.count(User.posts) }).all();
   * ```
   */
  select<const I extends SelectItems<M, S>>(
    items: I,
  ): PreserveRequired<this, Select<M, Simplify<SelectRow<I>>, S, P & ItemsParams<I>, X | ItemsOuter<I, S>, CteColumnsOf<I>, V>> {
    return makeSelect(this as never, items) as never;
  }

  // -- batches --------------------------------------------------------------------------------

  /**
   * The rows in arrays of `size`, walking the primary key (`WHERE pk > last ORDER BY pk
   * LIMIT size`), so memory stays flat and each batch is an index range scan.
   * `load()` and `lock()` apply per batch; a custom `orderBy`
   * or slicing is refused.
   */
  async *batches(size = 1000, ...check: Runnable<P, X>): AsyncGenerator<R[], void, undefined> {
    void check;
    if (!Number.isInteger(size) || size < 1) {
      throw new RangeError("batch size must be at least 1");
    }
    if (this.state.order.length) {
      throw new QueryError("batches() walk the primary key in order; drop orderBy()");
    }
    if (this.state.limit !== undefined || this.state.offset !== undefined) {
      throw new QueryError("batches() can't be used on a sliced query set");
    }
    const pk = this.meta.key.map((f) => this.meta.column(f));
    let last: unknown[] | undefined = undefined;
    const seen = new Set<string>();
    for (;;) {
      const page = last === undefined ? this : this.clone({ filters: [...this.state.filters, keyAfter(pk, last)] });
      const objs = (await internalLoop(seen, () => page.clone({ order: pk.map((c) => c.asc()), limit: size }).fetch())) as R[];
      if (objs.length) {
        yield objs;
      }
      if (objs.length < size) {
        return;
      }
      last = this.meta.key.map((f) => fieldValue(objs[objs.length - 1] as object, f.name));
    }
  }

  /** Every row, fetched `batchSize` at a time (see {@link batches}). */
  async *iterate(batchSize = 1000, ...check: Runnable<P, X>): AsyncGenerator<R, void, undefined> {
    for await (const batch of this.batches(batchSize, ...check)) {
      yield* batch;
    }
  }

  private checkPath(p: RelationPath<ModelSpec, string, readonly Hop[]>): void {
    if (!(p instanceof RelationPath) || modelOf(p)) {
      throw new TypeError(`expected a relation such as ${this.meta.name}.<relation>, got ${String(p)}`);
    }
    if (p[PATH].root !== this.meta) {
      throw new QueryError(`${String(p)} does not start at ${this.meta.name}`);
    }
    noAlias(p);
  }

  // -- IR -------------------------------------------------------------------------------------

  /** @internal */
  context(params: unknown[], outer: IRContext | undefined, ctes: Ctes | undefined): IRContext {
    const ctx = new IRContext(this.source(), params, outer, ctes);
    if (this.state.from) {
      ctx.useCte(this.state.from as unknown as CteLike);
    }
    return ctx;
  }

  /**
   * @internal The query's IR and the context it compiled in (`finish()` it to declare
   * its CTEs). In a subquery (`outer`) or a CTE (`ctes`) related loading is left out.
   */
  queryIr(op: string, params: unknown[], outer?: IRContext, ctes?: Ctes, prefetch = true): [IR, IRContext] {
    const s = this.state;
    const ctx = this.context(params, outer, ctes);
    const ir: IR = { op, model: this.rootName() };
    if (s.withoutDefaults) ir["without_defaults"] = s.withoutDefaults;
    if (s.withoutRootFilter) ir["without_root_filter"] = true;
    if (s.withoutRelated) ir["without_related"] = true;
    if (s.modelFields !== undefined) {
      ir["model_fields"] = s.modelFields;
      if (s.withDefaultFields) ir["with_default_fields"] = true;
    }
    if (s.relatedFields?.length && op === "select" && outer === undefined && ctes === undefined) ir["related_fields"] = s.relatedFields;
    if (s.modelHelpers?.length) ir["model_helpers"] = s.modelHelpers;
    if (s.from) {
      ir["from"] = s.from.name;
    }
    if (s.joins.length) {
      ir["joins"] = s.joins.map(([cte, on, isOuter]) => {
        ctx.useCte(cte as unknown as CteLike);
        return { cte: cte.name, on: on.ir(ctx), outer: isOuter };
      });
    }
    if (s.filters.length) {
      ir["filters"] = s.filters.map((f) => f.ir(ctx));
    }
    if (s.order.length) {
      ir["order"] = s.order.map((o) => o.ir(ctx));
    }
    if (s.limit !== undefined) {
      ir["limit"] = s.limit instanceof ParamRef ? s.limit.slot(ctx.params) : ctx.param(s.limit);
    }
    if (s.offset !== undefined) {
      ir["offset"] = s.offset instanceof ParamRef ? s.offset.slot(ctx.params) : ctx.param(s.offset);
    }
    const top = outer === undefined && ctes === undefined;
    if (op === "select" && top) {
      const annotations = this.annotations();
      if (annotations.length) ir["annotations"] = annotations.map((a) => ({ name: a.name, expr: a.ir(ctx) }));
    }
    if (s.related.length && op === "select" && top) {
      ir["select_related"] = s.related.map((p) => [...p]);
    }
    if (s.prefetch.length && op === "select" && top && prefetch) {
      ir["prefetch"] = prefetchIr(this.meta, s.prefetch.map((p) => [[...p.path[PATH].path], p]), params);
    }
    if (s.lock) {
      if (op !== "select") {
        throw new QueryError(`${op}() can't lock rows; lock() applies to reading rows`);
      }
      ir["lock"] = s.lock;
    }
    ctx.addWindows(ir);
    return [ir, ctx];
  }

  /** @internal */
  assertStandalone(): void {
    if (this.state.via) throw new TypeError(`a relation query set can only be used inside load(); use ${this.meta.name}.objects for a standalone query`);
  }

  /** @internal */
  selectIr(op: string, params: unknown[]): IR {
    this.assertStandalone();
    const [ir, ctx] = this.queryIr(op, params);
    return ctx.finish(ir);
  }

  /** @internal */
  subqueryIr(ctx: IRContext, what: string): IR {
    this.assertStandalone();
    if (this.state.lock) {
      throw new QueryError("a subquery can't lock rows");
    }
    void what;
    return this.queryIr("select", ctx.params, ctx)[0];
  }

  /** @internal */
  cteIr(params: unknown[], ctes: Ctes): IR {
    this.assertStandalone();
    return this.queryIr("select", params, undefined, ctes)[0];
  }

  /**
   * @internal
   * `guard: false` skips the unfiltered-write check. `updateMany()` needs it: its rows
   * set the keys, so the query set has no filter by design. Only `update()` (`joins`) runs on a query set with `join()`.
   */
  mutationIr(op: string, params: unknown[], values?: object, guard = true, joins = false): IR {
    this.assertStandalone();
    this.assertNoLoad(op);
    const s = this.state;
    if (s.limit !== undefined || s.offset !== undefined) {
      throw new QueryError(`${op}() is not supported on a sliced query set`);
    }
    if (s.lock) {
      throw new QueryError(`${op}() locks the rows it changes; drop lock()`);
    }
    if (s.from || (s.joins.length && !joins)) {
      throw new QueryError(`${op}() writes the model's table; it can't run on a query set with from() or join()`);
    }
    // An inner join keeps only the rows that match; an outer join and a relation path in SET keep every row.
    const narrowed = s.joins.some(([, , outer]) => !outer);
    // A filter that is always true (`and()` of no conditions) writes every row, as no filter does.
    if (guard && !s.everyRow && !narrowed && s.filters.every((f) => constantTruth(f) === true) && !resolve(s.db).allowUnfilteredWrites) {
      throw new UnfilteredWriteError(op, this.meta.name);
    }
    const ctx = new IRContext(this.meta, params);
    const ir: IR = { op, model: this.meta.label, filters: s.filters.map((f) => f.ir(ctx)) };
    if (s.joins.length) {
      ir["joins"] = s.joins.map(([cte, on, isOuter]) => {
        ctx.useCte(cte as unknown as CteLike);
        return { cte: cte.name, on: on.ir(ctx), outer: isOuter };
      });
    }
    if (s.withoutDefaults) ir["without_defaults"] = s.withoutDefaults;
    if (s.withoutRootFilter) ir["without_root_filter"] = true;
    if (values !== undefined) {
      ir["set"] = assignments(this.meta, values, ctx);
    }
    return ctx.finish(ir);
  }

  /**
   * This query compiled once, to run many times with `param()` values (typed by what
   * each `param()` is compared with):
   *
   * ```ts
   * const byAuthor = Post.objects.filter(Post.authorId.eq(param("author"))).prepare();
   * const posts = await byAuthor.all({ author: 3n });
   * ```
   */
  prepare(...check: [X] extends [never] ? [] : [error: "a prepared query can't read outer() columns"]): PreserveRequired<this, Prepared<M, R, P>> {
    void check;
    this.assertStandalone();
    return new Prepared(this as never) as never;
  }

  /** The SELECT this query runs, parameters inlined (for debugging). */
  sql(...check: Runnable<P, X>): string {
    void check;
    const params: unknown[] = [];
    const ir = this.selectIr("select", params);
    return call(() => this.meta.registry.native().sql(...withScope(JSON.stringify(ir), params)));
  }

  /** Inspect planned templates without running the query. Use onQuery() for
   * actual statements and explain() for the physical database strategy. */
  inspect(...check: Runnable<P, X>): QueryInspection {
    void check;
    const params: unknown[] = [];
    return this.inspectIr(this.selectIr("select", params), params);
  }

  private inspectIr(ir: IR, params: unknown[]): QueryInspection {
    return call(() => inspection(inspector(this.meta, this.state.db).inspect(...withScope(JSON.stringify(ir), params))));
  }

  /**
   * The database's plan for this query's SELECT (not for its prefetch queries).
   *
   * Postgres gives `EXPLAIN` text; `analyze: true` runs the query with
   * `EXPLAIN (ANALYZE, BUFFERS)` and adds the real times and row counts. SQLite gives
   * `EXPLAIN QUERY PLAN`, each step indented under its parent, and has no `analyze`.
   */
  async explain(options: { readonly analyze?: boolean } = {}): Promise<string> {
    const bound: unknown[] = [];
    return this.explainIr(this.selectIr("select", bound), bound, options.analyze ?? false);
  }

  /** @internal */
  explainIr(ir: IR, bound: unknown[], analyze: boolean): Promise<string> {
    if (analyze && this.state.lock) {
      throw new QueryError("explain({ analyze: true }) would run the query and take its row locks; drop lock() to explain it");
    }
    const [json, params] = withScope(JSON.stringify(ir), bound);
    const db = this.db();
    const engine = db.reader();
    return db.send((tx, trace) => engine.explain(json, params, analyze, tx, trace));
  }

  // -- execution ------------------------------------------------------------------------------

  /** @internal */
  db(): Database {
    return resolve(this.state.db);
  }

  /** @internal */
  async fetch(): Promise<R[]> {
    const params: unknown[] = [];
    const ir = this.selectIr("select", params);
    checkRunnable(this.meta, this.state);
    const db = this.db();
    const res = (await db.run(ir, params)) as NativeSelect;
    return new Builder(db.registry, this.state.db).select(res) as R[];
  }

  /**
   * A new query set with an empty result cache: `await qs.all()` queries afresh, and `await qs` reuses its first result.
   * It also marks "every row", which lets `update()` and `delete()` run with no filter.
   */
  all(): this {
    return this.clone({ everyRow: true });
  }

  /**
   * `await qs`: the rows. The query runs on the first `await` of this query set; later
   * ones give the same rows again (see {@link cachedRows}). Nothing runs before.
   */
  then<A = R[], B = never>(
    this: QuerySet<M, R, S, P, X> & Awaitable<P, X>,
    onfulfilled?: ((rows: R[]) => A | PromiseLike<A>) | null,
    onrejected?: ((reason: unknown) => B | PromiseLike<B>) | null,
  ): Promise<A | B> {
    this.assertStandalone();
    return this.fromCache().then(onfulfilled, onrejected);
  }

  /** @internal */
  fromCache(): Promise<R[]> {
    this.assertStandalone();
    return cachedRows(this, () => this.fetch().then((rows) => this.checkRows(rows)), this !== (this.meta.objects as unknown));
  }

  async *[Symbol.asyncIterator](): AsyncGenerator<R, void, undefined> {
    yield* await this.fromCache();
  }

  /** @internal Check presence without changing result values or uniqueness. */
  checkRows<T>(rows: T[]): T[] {
    if (this.state.required && !rows.length) {
      throw new (this.meta.model.DoesNotExist)(`no ${this.meta.name} matches the query`);
    }
    return rows;
  }

  /** @internal The active default order and filtered flag; the engine needs only the model and the bypass. */
  readDefaults(): { order: { field: string; desc: boolean; nulls: "first" | "last" | null }[]; filtered: boolean } {
    return JSON.parse(call(() => this.meta.registry.native().effectiveOrder(this.defaultsSelect())));
  }

  private defaultsSelect(): string {
    return JSON.stringify({ model: this.meta.label, without_defaults: this.state.withoutDefaults, without_root_filter: this.state.withoutRootFilter ?? false, from: this.state.from ? "cte" : null });
  }

  /**
   * The default filters of this query as `{ source, name, expr, active }`. `active` is false for a
   * default that `withoutDefaults()` removed. `expr` is the IR expression the default was declared
   * with; scope values are not filled in.
   */
  currentFilter(): { source: string; name: string; expr: unknown; active: boolean }[] {
    return JSON.parse(call(() => this.meta.registry.native().currentFilter(this.defaultsSelect())));
  }

  /** @internal The order of this read: `orderBy()`, else the schema default order, else the pk. */
  defaultOrder(): readonly Ordering<string, unknown>[] {
    if (this.state.order.length) return this.state.order;
    const keys = this.readDefaults().order;
    if (keys.length) {
      return keys.map((k) => new Ordering(this.meta.column(this.meta.fieldByIr.get(k.field)!), k.desc, k.nulls ?? undefined));
    }
    return this.meta.key.map((f) => this.meta.column(f).asc());
  }

  /**
   * A page of rows by keyset: `paginate({ first: 20, after })` reads on from a cursor,
   * `paginate({ last: 20, before })` reads back.
   *
   * The order is `orderBy()`, else the schema default order, else the primary key; the
   * primary key is added when the order is not unique. Order columns are columns of the
   * model itself, and a nullable one needs `{ nulls }`. `load()` and
   * query defaults apply to each page.
   */
  async paginate(options: PageOptions, ...check: Runnable<P, X>): Promise<Page<R>> {
    void check;
    const { size, forward } = checkPaging(options);
    if (this.state.limit !== undefined || this.state.offset !== undefined) {
      throw new QueryError("paginate() can't be used on a sliced query set");
    }
    const keys = keyset(this.meta, this.defaultOrder());
    const fp = fingerprint(this.meta, keys);
    const order = keys.map(([, o]) => (forward ? o : o.reversed()));
    const helpers = [...(this.state.modelHelpers ?? [])];
    for (const [f] of keys) if (!helpers.includes(f.ir)) helpers.push(f.ir);
    const cursor = (forward ? options.after : options.before) ?? null;
    const filters = cursor === null ? this.state.filters : [...this.state.filters, after(this.meta, order, decodeCursor(this.meta, cursor, fp, keys))];
    const fetched = (await this.clone({ modelHelpers: helpers, filters, order, limit: size + 1, offset: undefined }).fetch()) as R[];
    const more = fetched.length > size;
    const items = forward ? fetched.slice(0, size) : fetched.slice(0, size).reverse();
    return {
      items,
      hasNext: forward ? more : cursor !== null,
      hasPrevious: forward ? cursor !== null : more,
      nextCursor: items.length ? encodeCursor(fp, keys, items[items.length - 1] as object) : null,
      previousCursor: items.length ? encodeCursor(fp, keys, items[0] as object) : null,
    };
  }

  /** The first row by the current ordering (the primary key if none), or `null`.
   * Lazy: no query runs until the result is awaited. */
  first(): OneRowQuery<RequiredResult<this, R>, P, X, V> {
    return this.at(0);
  }

  /** @internal */
  protected firstRows(n: number | ParamRef<string> = 0, order = this.defaultOrder()): this {
    this.noCuts(n === 0 ? "first()" : "at()");
    return this.clone({ order, offset: n === 0 ? undefined : n, limit: 1, cuts: ["slice"] }) as never;
  }

  /** The last row by the current ordering (the primary key if none), or `null`.
   * Throws `QueryError` on a query set with a limit, an offset or a slice: the last row of
   * a slice is not the last row of the reversed order. */
  last(): OneRowQuery<RequiredResult<this, R>, P, X, V> {
    this.noCuts("last()");
    return new OneRowQuery(() => this.firstRows(0, this.defaultOrder().map((o) => o.reversed())) as never, pickFirst);
  }

  /**
   * The row at position `n` of the current ordering (the primary key if none), or
   * `null`; `n` may be a `param()` in a prepared query. `at(-1)` is `last()`; another
   * negative index throws. Throws `QueryError` on a query set with a limit, an offset
   * or a slice.
   */
  at<N extends string>(n: ParamRef<N>): OneRowQuery<RequiredResult<this, R>, P & ParamValues<N, number | bigint>, X, V>;
  at(n: number): OneRowQuery<RequiredResult<this, R>, P, X, V>;
  at(n: number | ParamRef<string>): unknown {
    if (!(n instanceof ParamRef)) {
      if (!Number.isInteger(n) || n < -1) throw new RangeError("at() takes a non-negative integer, or -1");
      if (n === -1) return this.last();
    }
    const qs = this.firstRows(n);
    return new OneRowQuery(() => qs, pickFirst);
  }

  /** The single matching row or null; multiple matches always throw.
   * `require().get()` also throws `Model.DoesNotExist` when absent. */
  get<const C extends readonly Expression<boolean | null, Allowed<S>, unknown>[]>(
    ...conditions: C
  ): OneRowQuery<RequiredResult<this, R>, P & ParamsOfAll<C>, X | OuterRefs<ScopesOf<C>, S>> {
    this.noCuts("get()");
    // filter() resolves the null rule once, and here, so a bad condition throws when get() is called.
    const filtered = this.filter(...(conditions as unknown as never[])) as unknown as QuerySet<M, R>;
    return new OneRowQuery(() => filtered.limit(2) as never, (rows) => (rows.length ? one(this.meta, rows) : null), true);
  }

  /** The number of rows. */
  async count(...check: Runnable<P, X>): Promise<number> {
    void check;
    const params: unknown[] = [];
    const ir = this.selectIr("count", params);
    return (await this.db().run(ir, params)) as number;
  }

  /** Whether any row matches. For `EXISTS` inside another query use `exists()`. */
  async exists(...check: Runnable<P, X>): Promise<boolean> {
    void check;
    const params: unknown[] = [];
    const ir = this.selectIr("exists", params);
    return (await this.db().run(ir, params)) as boolean;
  }

  /**
   * The rows whose `field` (the primary key by default, else a unique field) is one of
   * `ids`, by that value. Missing ids are left out; without `ids`, every row. Big id
   * lists run as several queries.
   */
  async inBulk<T = M["pk"]>(
    ids?: readonly In<T>[] | null,
    options: { readonly field?: Column<T, M["name"]> } = {},
  ): Promise<Map<T, R>> {
    this.assertStandalone();
    if (options.field === undefined && this.meta.key.length > 1) {
      throw new QueryError(`inBulk() maps one key field; ${this.meta.name} has a key of several fields, so pass { field } or use filter()`);
    }
    const col = options.field ?? (this.meta.column(this.meta.pk) as Column<T, M["name"]>);
    if (!(col instanceof Column) || col.root !== this.meta || col.path.length) {
      throw new TypeError(`inBulk({ field }) takes a column of ${this.meta.name}, got ${String(col)}`);
    }
    if (!(col.field.primaryKey || col.field.unique)) {
      throw new QueryError(`inBulk({ field: ${String(col)} }) needs a unique field`);
    }
    if (this.state.limit !== undefined || this.state.offset !== undefined) {
      throw new QueryError("inBulk() can't be used on a sliced query set");
    }
    const name = col.field.name;
    const out = new Map<T, R>();
    const add = (objs: R[]): void => {
      for (const o of objs) {
        out.set(fieldValue(o as object, name) as T, o);
      }
    };
    if (ids === undefined || ids === null) {
      add(await this.clone({ modelHelpers: [...(this.state.modelHelpers ?? []), col.field.ir] }).fetch());
      return out;
    }
    const keys = [...new Set(ids)];
    const seen = new Set<string>();
    for (let i = 0; i < keys.length; i += IN_BULK_CHUNK) {
      add(await internalLoop(seen, () => this.clone({ modelHelpers: [...(this.state.modelHelpers ?? []), col.field.ir], filters: [...this.state.filters, col.in(keys.slice(i, i + IN_BULK_CHUNK) as never)] }).fetch()));
    }
    return out;
  }

  // -- writes ---------------------------------------------------------------------------------

  /** A write returns what `returning(...)` selects, not what `load()` selects. */
  private assertNoLoad(op: string): void {
    if (this.state.loads?.length || this.state.modelFields !== undefined) {
      throw new TypeError(
        `${op}() returns what returning(...) selects, not what load() selects; call ${op}(...).returning(${this.meta.name}.<column>, ...) instead`,
      );
    }
  }

  /**
   * `UPDATE` every matching row; values may be expressions (`{ views: Post.views.add(1) }`).
   * Gives the number of rows updated, or with `.returning(...columns)` the updated rows.
   */
  update(values: M["update"], removed?: never): WriteStatement<M, P>;
  /** `param()` values make the statement a template: `.prepare()` compiles it, and `run({ ... })` binds the values. */
  update<const W extends WithParams<M["update"]>>(values: W & Known<W, M["update"]>, removed?: never): WriteStatement<M, P & SetParams<M["update"], W>>;
  update(values: M["update"], removed?: never): WriteStatement<M, P> {
    noReturningOption("update", removed);
    const adapted = splitAdapted(this.meta, values);
    if (adapted?.pending.size) return adaptedUpdate(WriteStatement, this as never, adapted.checked, adapted.pending, this.meta) as unknown as WriteStatement<M, P>;
    if (adapted) values = adapted.checked as M["update"];
    return new WriteStatement<M, P>(this.meta, (names, returning) => this.updateValues(values, returning, names), (names, returning) => {
      const params: unknown[] = [];
      const ir = this.mutationIr("update", params, values, true, true);
      if (!(ir["set"] as unknown[]).length) return emptyInspection();
      if (returning) ir["returning"] = true;
      if (returning && names) ir["model_fields"] = names;
      return this.inspectIr(ir, params);
    }, (names, returning) => this.heldUpdate(values, returning, names));
  }

  private heldUpdate(values: M["update"], returning: boolean, names: readonly string[] | undefined): PreparedWrite<unknown> {
    this.db();
    const params = new SlotParams();
    const ir = this.mutationIr("update", params, values, true, true);
    const empty = !(ir["set"] as unknown[]).length;
    if (returning) {
      ir["returning"] = true;
      if (names) ir["model_fields"] = names;
    }
    return prepareSet(this as never, empty ? null : ir, params, returning);
  }

  private async updateValues(values: M["update"], returning: boolean, names?: readonly string[]): Promise<number | M["row"][]> {
    const params: unknown[] = [];
    const ir = this.mutationIr("update", params, values, true, true);
    if (!(ir["set"] as unknown[]).length) {
      return returning ? [] : 0;
    }
    return this.write(ir, params, returning, names);
  }

  /**
   * Checks `update(values)` as `update()` does, without SQL or I/O, for a package that
   * must check a write before its own I/O. `unique`: the filters pin one row by a
   * non-null primary key or unique field. `execute()` runs the update.
   */
  prepareUpdate(values: M["update"]): PreparedUpdate<M> {
    return this.prepareUpdateWith(values, true);
  }

  private prepareUpdateWith(values: M["update"], guard: boolean): PreparedUpdate<M> {
    this.db();
    const params: unknown[] = [];
    // Only `updateMany` passes guard=false, and it refuses a joined query set.
    const ir = this.mutationIr("update", params, values, guard, guard);
    const unique = call(() => this.meta.registry.native().uniqueRowUpdate(...withScope(JSON.stringify(ir), params), allowedWrites()));
    return { unique, execute: (data = values, options = {}) => this.updateValues(data, options.returning ?? false, options.fields) };
  }

  /**
   * `DELETE` every matching row. Gives the number of rows deleted, or with
   * `.returning(...columns)` the deleted rows.
   */
  delete(...[removed]: DeleteArgs<M>): WriteStatement<M, P> {
    noReturningOption("delete", removed);
    const plan = (names: readonly string[] | undefined, returning: boolean) => {
      const params: unknown[] = [];
      const ir: IR = { ...this.mutationIr("delete", params), returning };
      return { ir, params, names };
    };
    return new WriteStatement<M, P>(this.meta, (names, returning) => {
      const p = plan(names, returning);
      return this.write(p.ir, p.params, returning, names);
    }, (names, returning) => {
      const p = plan(names, returning);
      if (returning && names) p.ir["model_fields"] = names;
      return this.inspectIr(p.ir, p.params);
    }, (names, returning) => {
      this.db();
      const params = new SlotParams();
      const ir: IR = { ...this.mutationIr("delete", params), returning };
      if (returning && names) ir["model_fields"] = names;
      return prepareSet(this as never, ir, params, returning);
    });
  }

  private async write(ir: IR, params: unknown[], returning: boolean, names?: readonly string[]): Promise<number | M["row"][]> {
    if (returning) {
      ir["returning"] = true;
      if (names) ir["model_fields"] = names;
    }
    const db = this.db();
    const res = await db.run(ir, params);
    return returning ? (new Builder(db.registry, this.state.db).returned(res as NativeReturned) as M["row"][]) : (res as number);
  }

  /**
   * `UPDATE` each row to its own values: `rows` have the primary key and the fields to
   * set (the same fields in every row). Rows outside this query set's filters are left
   * alone. One statement per `batchSize` rows (by default as many as fit), all in one
   * transaction. Gives the number of rows updated, or the rows with `returning`.
   */
  updateMany(rows: readonly UpdateManyRow<M>[], options?: UpdateManyOptions<M>): WriteStatement<M, P>;
  /** `param("rows", { fields })`: the rows come with each call of the prepared write; the primary key is among the fields. */
  updateMany<N extends string, const C extends readonly Column<any, any, any, any>[]>(rows: RowsRef<N, C>, options?: UpdateManyOptions<M>): WriteStatement<M, P & ParamValues<N, readonly RowOf<C>[]>>;
  updateMany(rows: readonly UpdateManyRow<M>[] | RowsRef<string, readonly Column<any, any, any, any>[]>, options: UpdateManyOptions<M> = {}): WriteStatement<M, P> {
    noReturningOption("updateMany", (options as { returning?: unknown }).returning);
    if (options.updateValues) options = { ...options, updateValues: adaptValues(this.meta, options.updateValues, "updateValues") };
    if (rows instanceof RowsRef) {
      const ref = rows;
      const missing = (): never => { throw new QueryError(`${ref} is a placeholder of a prepared write; call .prepare()`); };
      return new WriteStatement<M, P>(
        this.meta,
        async () => missing(),
        () => missing(),
        (names, returning) => prepareUpdateManyRows(this as never, ref, returning ? "list" : "count", names, options.batchSize, options.updateValues),
      );
    }
    const { checked, pending } = splitBatch(this.meta, rows);
    if (pending.size) return adaptedUpdateMany(WriteStatement, this as never, checked, pending, options, this.meta) as unknown as WriteStatement<M, P>;
    return new WriteStatement<M, P>(
      this.meta,
      (names, returning) => this.executeUpdateMany(checked, options, returning, names),
      (names, returning) => this.inspectUpdateMany(checked, options, returning, names),
    );
  }

  /** @internal */
  inspectUpdateMany(rows: readonly UpdateManyRow<M>[], options: UpdateManyOptions<M>, returning = false, names?: readonly string[]): QueryInspection {
    const { prepared, batchSize, params, ir, many } = this.updateManyPlan(rows, options);
    if (ir === null) return emptyInspection();
    const [filters, scoped] = withScope(JSON.stringify(ir["filters"]), params, "filters");
    return call(() => inspection(inspector(this.meta, this.state.db).inspectUpdateMany(this.meta.label, prepared.fields, prepared.rows, filters, scoped, batchSize ?? null, returning, JSON.stringify(this.state.withoutDefaults), returning ? names ?? null : null, many)));
  }

  /** @internal Checks `updateMany(rows)`, write protection too, before a `prepare` call. */
  checkUpdateRows(rows: readonly UpdateManyRow<M>[], options: UpdateManyOptions<M>): void {
    this.updateManyPlan(rows, options);
    const first = rows[0] as object | undefined;
    if (first === undefined) return;
    const key = new Set<string>(this.meta.key.map((f) => f.name));
    this.prepareUpdateWith(Object.fromEntries(Object.entries(first).filter(([name]) => !key.has(name))) as M["update"], false);
    this.inspectUpdateMany(rows, options); // rejects a bad row before any upload
  }

  private updateManyPlan(rows: readonly UpdateManyRow<M>[], options: UpdateManyOptions<M>) {
    const { batchSize, updateValues } = options;
    refuseEmptyUpdateValues(updateValues);
    if (batchSize !== undefined && (!Number.isInteger(batchSize) || batchSize < 1)) {
      throw new RangeError("batchSize must be at least 1");
    }
    this.mutationIr("update", [], undefined, false); // refuses sliced and locked query sets
    const prepared = prepareUpdateRows(this.meta, rows);
    if (!prepared.rows.length) {
      return { prepared, batchSize, params: [], ir: null, many: undefined };
    }
    const params: unknown[] = [];
    const ir = this.mutationIr("update", params, undefined, false);
    if ("with" in ir) {
      throw new QueryError("updateMany() filters can't read CTEs");
    }
    return { prepared, batchSize, params, ir, many: this.manyArgument(prepared.exprs, updateValues, params) };
  }

  /** The expression rows and the `updateValues` for the engine; the parameters of `updateValues` follow the filters'. */
  private manyArgument(exprs: RowExprs | undefined, updateValues: object | undefined, params: unknown[]): NativeMany | undefined {
    const sets = updateValues === undefined ? [] : assignments(this.meta, updateValues, new IRContext(this.meta, params));
    if (exprs === undefined && !sets.length) return undefined;
    return [JSON.stringify({ update_values: sets, shapes: exprs?.shapes ?? [] }), exprs?.shapeOf ?? [], exprs?.slots ?? []];
  }

  /** @internal */
  async executeUpdateMany(
    rows: readonly UpdateManyRow<M>[],
    options: UpdateManyOptions<M> = {},
    returning = false,
    names?: readonly string[],
  ): Promise<number | M["row"][]> {
    const { prepared, batchSize, params, ir, many } = this.updateManyPlan(rows, options);
    if (ir === null) return returning ? [] : 0;
    const db = this.db();
    const [filters, scoped] = withScope(JSON.stringify(ir["filters"]), params, "filters");
    const res = await db_wait(db, (tx, allowed, trace) =>
      db.engine.updateMany(this.meta.label, prepared.fields, prepared.rows, filters, scoped, returning, batchSize ?? null, tx, JSON.stringify(this.state.withoutDefaults), allowed, trace, returning ? names ?? null : null, many),
      ["update_many", this.meta.label, prepared.fields, filters],
    );
    return returning ? (new Builder(db.registry, this.state.db).returned(res as NativeReturned) as M["row"][]) : (res as number);
  }

  /**
   * `INSERT` one row; gives the new instance with database defaults (ids, timestamps)
   * filled in. `.onConflict(...)` makes it an upsert that gives the affected-row count,
   * or the row with `.returning()`.
   */
  insert(values: M["insert"]): InsertOne<M, P>;
  /** `param()` values make the statement a template: `.prepare()` compiles it, and `run({ ... })` binds the values. */
  insert<const W extends InsertWithParams<M["insert"]>>(values: W & Known<W, M["insert"]>): InsertOne<M, P & SetParams<M["insert"], W>>;
  insert(values: M["insert"]): InsertOne<M, P> {
    this.assertStandalone();
    this.assertNoLoad("insert");
    const adapted = splitAdapted(this.meta, values);
    if (adapted?.pending.size) return adaptedInsert<M>(InsertOne, this as never, adapted.checked, adapted.pending, this.meta) as unknown as InsertOne<M, P>;
    if (adapted) values = adapted.checked as M["insert"];
    return new InsertOne<M, P>(
      this.meta,
      (conflict, returning, names) => this.insertRows([values], conflict, returning, null, names),
      (conflict, returning, names) => this.inspectInsert([values], conflict, returning, null, names),
      (conflict, shape, names) => prepareInsertOne(this as never, values, conflict, shape, names),
    );
  }

  /**
   * The row matching `lookup`, or a new row of `lookup` and `defaults`: `[row, created]`.
   * `lookup` names the fields of one unique constraint (the database checks this). Safe
   * under concurrency: the insert is `ON CONFLICT (lookup) DO NOTHING`, and a row that a
   * concurrent insert wins is read back. With a partial unique index, the lookup must be
   * unique among the rows the query set sees: the reads do not carry the index predicate.
   */
  async getOrInsert(lookup: Partial<M["insert"]>, options?: { readonly defaults?: Partial<M["insert"]> }): Promise<[M["row"], boolean]> {
    const key = lookupValues(this.meta, lookup);
    const cols = [...key.keys()].map((f) => this.meta.column(this.meta.fieldByIr.get(f)!));
    const given = Object.fromEntries(Object.entries(lookup).filter(([, v]) => v !== undefined));
    const values = { ...options?.defaults, ...given } as M["insert"];
    const where = cols.map((c) => c.eq(key.get(c.field.ir) as never)) as never[];
    // A replica can lag behind the insert's conflict, so the reads see the primary too.
    const reads = this.using("primary").clone({ limit: undefined, offset: undefined, cuts: [], required: false });
    const read = async (): Promise<M["row"] | null> => {
      const found = await reads.filter(...where).limit(2).fetch();
      return found.length ? (one(this.meta, found) as M["row"]) : null;
    };
    let found = await read();
    for (let round = 0; round < GET_OR_INSERT_ROUNDS; round++) {
      if (found !== null) {
        return [found, false];
      }
      const row = await this.insert(values).onConflict(cols as never, { update: false }).returning();
      if (row !== null) {
        return [row, true];
      }
      found = await read();
      // Bare bypass on purpose: it tells a row hidden by a default from a row deleted concurrently.
      if (found === null && (await new QuerySet<M>(this.meta, { ...EMPTY, db: reads.state.db, withoutDefaults: true }).filter(...where).exists())) {
        throw new QueryError(`getOrInsert: a ${this.meta.name} row matching the lookup exists, but the query set's filters hide it`);
      }
    }
    throw new QueryError(`getOrInsert: a ${this.meta.name} row matching the lookup was deleted concurrently ${GET_OR_INSERT_ROUNDS} times`);
  }

  /** Attaches local child values to an existing parent, without a change to the parent.
   * Only the child models of a multi-table model accept it. */
  async attach(parentId: In<M["pk"]>, values: M extends { readonly attach: infer A extends object } ? A : never): Promise<M["row"]> {
    const prepared = prepareAttach(this.meta, values);
    const db = this.db();
    const res = await db_wait(db, (tx, allowed, trace) => db.engine.attach(this.meta.label, parentId, prepared.fields, prepared.rows, tx, allowed, trace), ["attach", this.meta.label, prepared.fields]);
    return (new Builder(db.registry, this.state.db).returned(res as NativeReturned) as M["row"][])[0]!;
  }

  /** `attach` for many parents: `[parentId, values]` each. One multi-row insert; the rows come back in input order. */
  async attachMany(items: readonly (readonly [In<M["pk"]>, M extends { readonly attach: infer A extends object } ? A : never])[]): Promise<M["row"][]> {
    if (!items.length) return [];
    const prepared = prepareAttachMany(this.meta, items.map(([, values]) => values));
    const ids = items.map(([id]) => [id]);
    const db = this.db();
    const res = await db_wait(db, (tx, allowed, trace) => db.engine.attachMany(this.meta.label, ids, prepared.fields, prepared.rows, tx, allowed, trace), ["attachMany", this.meta.label, prepared.fields]);
    return new Builder(db.registry, this.state.db).returned(res as NativeReturned) as M["row"][];
  }

  /** `INSERT` many rows; gives the number of rows inserted, or the new instances in
   * input order with `.returning()`. Rows beyond the parameter limit, or beyond
   * `batchSize`, go to further statements in one transaction. */
  insertMany(rows: readonly M["insert"][], options?: BatchOptions): InsertMany<M, P>;
  /** `param("rows", { fields })`: the rows come with each call of the prepared write. */
  insertMany<N extends string, const C extends readonly Column<any, any, any, any>[]>(rows: RowsRef<N, C>, options?: BatchOptions): InsertMany<M, P & ParamValues<N, readonly RowOf<C>[]>>;
  /** `{ copy: true }`: load the rows with Postgres `COPY`, for large imports; gives the
   * row count. No `onConflict`, no instances. */
  insertMany(rows: readonly M["insert"][], options: CopyOptions): Promise<number>;
  insertMany(rows: readonly M["insert"][] | RowsRef<string, readonly Column<any, any, any, any>[]>, options?: BatchOptions | CopyOptions): InsertMany<M, P> | Promise<number> {
    this.assertStandalone();
    this.assertNoLoad("insertMany");
    if (rows instanceof RowsRef) {
      const ref = rows;
      if (options && "copy" in options && options.copy) throw new TypeError("insertMany(param(...), { copy: true }) is not supported");
      const missing = (): never => { throw new QueryError(`${ref} is a placeholder of a prepared write; call .prepare()`); };
      const size = (options as BatchOptions | undefined)?.batchSize;
      return new InsertMany<M, P>(
        this.meta,
        async () => missing(),
        () => missing(),
        undefined,
        (conflict, shape, names) => prepareInsertMany(this as never, ref, conflict, shape, names, size),
      );
    }
    const { checked, pending } = splitBatch(this.meta, rows as readonly M["insert"][]);
    rows = checked;
    if (options && "copy" in options && options.copy) {
      if (pending.size) return adaptedCopyRows(this as never, rows, pending, options) as unknown as Promise<number>;
      return this.copyRows(rows, options);
    }
    if (pending.size) return adaptedInsertMany<M>(InsertMany, this as never, rows, pending, options as BatchOptions | undefined, this.meta) as unknown as InsertMany<M, P>;
    const batchSize = (options as BatchOptions | undefined)?.batchSize ?? null;
    return new InsertMany<M, P>(this.meta, (conflict, returning, names) => this.insertRows(rows, conflict, returning, batchSize, names), (conflict, returning, names) => this.inspectInsert(rows, conflict, returning, batchSize, names));
  }

  /** @internal */
  protected async copyRows(rows: readonly object[], options: CopyOptions): Promise<number> {
    if ("onConflict" in options || (options as BatchOptions).batchSize !== undefined) {
      throw new TypeError("insertMany(rows, { copy: true }) can't be combined with onConflict or batchSize");
    }
    const prepared = prepareRows(this.meta, rows);
    if (!prepared.rows.length) {
      return 0;
    }
    const db = this.db();
    return (await db_wait(db, (tx, allowed, trace) => db.engine.copyInsert(this.meta.label, prepared.fields, prepared.rows, tx, allowed, trace), ["copy", this.meta.label, prepared.fields])) as number;
  }

  /**
   * Checks one `insert(values)` as `insert()` does, without SQL or I/O, for a package
   * that must check a write before its own I/O. `execute()` inserts the row.
   */
  prepareInsert(values: M["insert"]): PreparedInsert<M> {
    this.db();
    const prepared = prepareRows(this.meta, [values]);
    call(() => this.meta.registry.native().validateInsert(this.meta.label, prepared.fields, prepared.rows, allowedWrites()));
    return { execute: async (data = values, fields) => ((await this.insertRows([data], undefined, true, null, fields)) as M["row"][])[0]! };
  }

  /** @internal Checks `insertMany(rows)`, write protection too, without SQL or I/O. */
  checkInsertRows(rows: readonly M["insert"][], batchSize: number | null = null): void {
    this.db();
    this.checkBatchSize(batchSize);
    const prepared = prepareRows(this.meta, rows);
    call(() => this.meta.registry.native().validateInsert(this.meta.label, prepared.fields, prepared.rows, allowedWrites()));
  }

  private checkBatchSize(batchSize: number | null): void {
    if (batchSize !== null && !(Number.isInteger(batchSize) && batchSize >= 1)) {
      throw new TypeError("batchSize must be an integer of at least 1");
    }
  }

  /** @internal */
  protected insertPlan(rows: readonly object[], onConflict: Conflict | undefined, batchSize: number | null) {
    const prepared = prepareRows(this.meta, rows);
    const params: unknown[] = [];
    this.checkBatchSize(batchSize);
    const { conflict, update, set, conflictIndexes } = this.conflictPlan(prepared.fields, prepared.provided, onConflict, params);
    const [scopeJson, scopedParams] = withScope("{}", params);
    const scope: Record<string, number> = (JSON.parse(scopeJson) as { scope?: Record<string, number> }).scope ?? {};
    return { prepared, conflict, update, set, params: scopedParams, conflictIndexes, scope };
  }

  /** @internal The upsert part of an insert plan; `fields` are the columns and `provided` the ones the rows set. */
  conflictPlan(fields: readonly string[], provided: ReadonlySet<string>, onConflict: Conflict | undefined, params: unknown[]) {
    let conflict: string[] | null = null;
    let update: string[] | null = null;
    let set: string | null = null;
    let conflictIndexes: string[] | null = null;
    if (onConflict) {
      const o = onConflict.options as OnConflictOptions<M>;
      conflict = ownFields(this.meta, onConflict.columns as OwnColumn<M>[], "onConflict");
      if (!conflict.length) {
        throw new TypeError("onConflict needs the column(s) of a unique constraint");
      }
      if (typeof o?.update !== "boolean") {
        throw new TypeError("onConflict needs { update: true } or { update: false }");
      }
      if (o.index !== undefined) {
        conflictIndexes = (Array.isArray(o.index) ? o.index : [o.index]).map((ref: unknown) => {
          if (!(ref instanceof IndexRef)) {
            throw new TypeError(`onConflict { index } takes ${this.meta.name}.indexes.<name> or a list of them`);
          }
          if (ref.model !== this.meta.label) {
            throw new TypeError(`onConflict { index: ${String(ref)} } is not an index of ${this.meta.name}`);
          }
          return ref.name;
        });
      }
      if (!o.update && (o.updateFields !== undefined || o.updateValues !== undefined)) {
        throw new TypeError("onConflict { update: false } skips conflicting rows; it takes no updateFields or updateValues");
      }
      if (o.update) {
        if (o.updateFields !== undefined && !o.updateFields.length) {
          throw new TypeError("onConflict { updateFields: [] } updates nothing; use { update: false } to skip conflicting rows");
        }
        if (o.updateValues !== undefined && !Object.keys(o.updateValues).length) {
          throw new TypeError("onConflict { updateValues: {} } updates nothing; use { update: false } to skip conflicting rows");
        }
        const target = conflict;
        update =
          o.updateFields !== undefined
            ? ownFields(this.meta, o.updateFields, "updateFields")
            : o.updateValues === undefined
              ? fields.filter((f) => provided.has(f) && !target.includes(f) && !this.meta.key.some((k) => k.ir === f) && !this.meta.upsertDrop.has(f))
              : [];
        if (o.updateValues !== undefined) {
          const items = assignments(this.meta, o.updateValues, new IRContext(this.meta, params));
          const both = items.map((a) => a["field"] as string).filter((f) => update!.includes(f));
          if (both.length) {
            throw new TypeError(`onConflict updates ${both.join(", ")} in both updateFields and updateValues`);
          }
          set = JSON.stringify(items);
        }
      }
    }
    return { conflict, update, set, conflictIndexes };
  }

  protected inspectInsert(rows: readonly object[], onConflict: Conflict | undefined, returning: boolean, batchSize: number | null, names?: readonly string[]): QueryInspection {
    const { prepared, conflict, update, set, params, conflictIndexes, scope } = this.insertPlan(rows, onConflict, batchSize);
    if (!prepared.rows.length) return emptyInspection();
    const options = JSON.stringify({ conflict, update, set: set ? JSON.parse(set) : [], indexes: conflictIndexes, scope, without_defaults: this.state.withoutDefaults, model_fields: returning ? names : undefined });
    return call(() => inspection(inspector(this.meta, this.state.db).inspectInsert(this.meta.label, prepared.fields, prepared.rows, options, params, batchSize, returning)));
  }

  /** @internal */
  protected async insertRows(rows: readonly object[], onConflict: Conflict | undefined, returning: boolean, batchSize: number | null, names?: readonly string[]): Promise<M["row"][] | number> {
    const { prepared, conflict, update, set, params, conflictIndexes, scope } = this.insertPlan(rows, onConflict, batchSize);
    if (!prepared.rows.length) return returning ? [] : 0;
    const db = this.db();
    const res = await db_wait(db, (tx, allowed, trace) =>
      db.engine.insert(this.meta.label, prepared.fields, prepared.rows, conflict, update, set, params, tx, allowed, batchSize, conflictIndexes, trace, returning, JSON.stringify(scope), JSON.stringify(this.state.withoutDefaults), returning ? names ?? null : null),
      ["insert", this.meta.label, prepared.fields, conflict],
    );
    return returning ? (new Builder(db.registry, this.state.db).returned(res as NativeReturned) as M["row"][]) : (res as number);
  }

  toString(): string {
    return `QuerySet(${this.meta.name})`;
  }
}

/** The conflict target and options of an upsert. */
interface Conflict {
  readonly columns: readonly unknown[];
  readonly options: OnConflictOptions<ModelSpec>;
}

/** Plans an insert. `names` are the model fields `returning` selects; none gives the default selection. */
type InspectInsert = (conflict: Conflict | undefined, returning: boolean, names?: readonly string[]) => QueryInspection;

/** A set of values where a `param()` may stand for a value. */
type WithParams<T> = { [K in keyof T]?: T[K] | ParamRef<string> };

/** Like `WithParams`, keeping a required field required. */
type InsertWithParams<T> = { [K in keyof T]: T[K] | ParamRef<string> };

/** Rejects a key that the model does not have, as the plain overload does. */
type Known<W, T> = { [K in keyof W]: K extends keyof T ? unknown : never };

/** The values a call takes for the `param()`s among the values `W`. */
type SetParams<T, W> = UnionToIntersection<
  { [K in keyof W]: W[K] extends ParamRef<infer N extends string> ? (K extends keyof T ? ParamValues<N, Exclude<T[K], undefined>> : never) : never }[keyof W]
>;

/** Compiles an insert to a prepared write: the conflict, what a call gives, the `returning` fields. */
type HeldInsert = (conflict: Conflict | undefined, shape: WriteShape, names: readonly string[] | undefined) => unknown;

/** Runs an insert: the rows with `returning`, else the affected-row count. */
type RunInsert = (conflict: Conflict | undefined, returning: boolean, names?: readonly string[]) => Promise<unknown[] | number>;

/** The model fields that `returning(...columns)` selects; none gives `undefined`, the default selection. */
function returningNames(meta: ModelMeta, columns: readonly unknown[]): readonly string[] | undefined {
  if (!columns.length) return undefined;
  const names: string[] = [];
  for (const c of columns) {
    if (!(c instanceof Column) || c.root !== meta || c.path.length) {
      throw new TypeError(`returning() takes columns of ${meta.name}, got ${String(c)}; load relations of the returned rows with monorm.of(rows).load(...)`);
    }
    noAlias(c);
    names.push(...irNames(c.field));
  }
  if (new Set(names).size !== names.length) throw new TypeError("duplicate model field in returning()");
  return names;
}

/** `{ returning: true }` is gone: a write takes `.returning(...columns)`. */
function noReturningOption(op: string, removed: unknown): void {
  if (removed !== undefined) {
    throw new TypeError(`${op}() takes no returning option; call ${op}(...).returning(...columns) to get the rows`);
  }
}

/** A statement that runs once, when first awaited (or given `then` / `catch` /
 * `finally`), and caches its result. `OneRowQuery` (and `OneSelectRow`) set
 * `cacheResult` to `false`: each await of one runs the SQL again. */
abstract class Statement<T> implements Promise<T> {
  #promise: Promise<T> | undefined;
  readonly #site = siteNow();
  protected readonly cacheResult: boolean = true;

  get [Symbol.toStringTag](): string {
    return this.constructor.name;
  }

  /** @internal */
  protected abstract execute(): Promise<T>;

  private start(): Promise<T> {
    if (!this.cacheResult) return atSite(this.#site, () => this.execute());
    return (this.#promise ??= atSite(this.#site, () => this.execute()));
  }

  then<A = T, B = never>(onfulfilled?: ((value: T) => A | PromiseLike<A>) | null, onrejected?: ((reason: unknown) => B | PromiseLike<B>) | null): Promise<A | B> {
    return this.start().then(onfulfilled, onrejected);
  }

  catch<B = never>(onrejected?: ((reason: unknown) => B | PromiseLike<B>) | null): Promise<T | B> {
    return this.start().catch(onrejected);
  }

  finally(onfinally?: (() => void) | null): Promise<T> {
    return this.start().finally(onfinally);
  }
}

function pickFirst(rows: unknown[]): unknown {
  return rows[0] ?? null;
}

/**
 * `first()`, `last()`, `at(n)` and `get()`: one row of a query set, or `null`. It is a
 * query, not a result: each `then` / `catch` / `finally` runs the SQL again and the
 * object caches no row, so `qs.first()` starts no query by itself. A query that holds
 * `param()` placeholders can't be awaited: use `prepare()`.
 */
export class OneRowQuery<T, P = {}, X extends string = never, V = null> extends Statement<T> {
  readonly #shape: () => QuerySet<ModelSpec, unknown, string, P, X>;
  readonly #pick: (rows: unknown[]) => unknown;
  #shaped: QuerySet<ModelSpec, unknown, string, P, X> | undefined;
  /** @internal Every await runs the query again. */
  protected override readonly cacheResult = false;

  /** @internal */
  constructor(shape: () => unknown, pick: (rows: unknown[]) => unknown, private readonly unique = false) {
    super();
    this.#shape = shape as () => QuerySet<ModelSpec, unknown, string, P, X>;
    this.#pick = pick;
  }

  private shaped(): QuerySet<ModelSpec, unknown, string, P, X> {
    return (this.#shaped ??= this.#shape());
  }

  /** Loads one related row per parent into `name`, or `null` when absent. */
  label<const A extends string>(name: A): QuerySetOf<ModelSpec, NonNullable<T>, string, P, X, V extends Via<infer H, string | undefined, boolean, infer S0> ? Via<H, A, true, S0> : never> {
    if (this.unique) throw new TypeError("get() can't be loaded per parent; use [0].label(name)");
    const qs = this.shaped().label(name);
    return qs["clone"]({ one: true }) as never;
  }

  override then<A = T, B = never>(
    this: OneRowQuery<T, P, X, V> & Awaitable<P, X>,
    onfulfilled?: ((value: T) => A | PromiseLike<A>) | null,
    onrejected?: ((reason: unknown) => B | PromiseLike<B>) | null,
  ): Promise<A | B> {
    return super.then(onfulfilled, onrejected);
  }

  /** @internal */
  protected async execute(): Promise<T> {
    const qs = this.shaped();
    return this.#pick(qs.checkRows(await qs.fetch())) as T;
  }

  /** This query compiled once, to run with `param()` values: `run(values)` gives the row or `null`. */
  prepare(...check: [X] extends [never] ? [] : [error: "a prepared query can't read outer() columns"]): PreparedOneRowQuery<T, P> {
    void check;
    return new PreparedOneRowQuery(new Prepared(this.shaped() as never), this.#pick);
  }

  /** The SELECT this query runs, parameters inlined (for debugging). */
  sql(...check: Runnable<P, X>): string {
    return this.shaped().sql(...check);
  }

  /** Inspect the planned templates without running the query. */
  inspect(...check: Runnable<P, X>): QueryInspection {
    return this.shaped().inspect(...check);
  }
}

/** @internal What a `PreparedOneRowQuery` needs from the prepared read under it. */
export interface PreparedRows<P> {
  readonly params: ReadonlySet<string>;
  all(...values: Values<P>): Promise<unknown[]>;
  inspect(...values: Values<P>): QueryInspection;
  sql(...values: Values<P>): string;
}

/** A one-row query compiled by `OneRowQuery.prepare()`. */
export class PreparedOneRowQuery<T, P> {
  /** @internal */
  constructor(private readonly prepared: PreparedRows<P>, private readonly pick: (rows: unknown[]) => unknown) {}

  /** The names of the values each call takes. */
  get params(): ReadonlySet<string> {
    return this.prepared.params;
  }

  /** Runs the query with `values`: the row, or `null`. */
  async run(...values: Values<P>): Promise<T> {
    return this.pick(await this.prepared.all(...values)) as T;
  }

  inspect(...values: Values<P>): QueryInspection {
    return this.prepared.inspect(...values);
  }

  sql(...values: Values<P>): string {
    return this.prepared.sql(...values);
  }
}

/** A write that can be inspected without execution and runs once when awaited. */
export class InspectedStatement<T, P = {}> extends Statement<T> {
  /** @internal `withNames` runs the same write with other `returning` fields. */
  constructor(
    private readonly run: () => Promise<T>,
    private readonly inspectPlan: () => QueryInspection,
    private readonly withNames?: (names: readonly string[] | undefined) => InspectedStatement<T, P>,
    private readonly held?: () => unknown,
  ) { super(); }
  inspect(): QueryInspection { return this.inspectPlan(); }
  /** This write compiled once, to run with `param()` values: `run(values)` gives `T`. */
  prepare(): PreparedWrite<T, P> {
    if (!this.held) throw new TypeError("this write can't be prepared");
    return this.held() as PreparedWrite<T, P>;
  }
  protected async execute(): Promise<T> { return this.run(); }
  /** @internal The same write, returning the model fields `names`. */
  withFields(names: readonly string[] | undefined): InspectedStatement<T, P> {
    if (!this.withNames) throw new TypeError("this write takes no returning fields");
    return this.withNames(names);
  }
}

/** A write that gives the row count; `.returning(...columns)` gives the rows. */
export class WriteStatement<M extends ModelSpec, P = {}> extends Statement<number> {
  readonly #meta: ModelMeta;
  readonly #run: (names: readonly string[] | undefined, returning: boolean) => Promise<number | unknown[]>;
  readonly #inspect: (names: readonly string[] | undefined, returning: boolean) => QueryInspection;
  readonly #held: ((names: readonly string[] | undefined, returning: boolean) => unknown) | undefined;

  /** @internal */
  constructor(
    meta: ModelMeta,
    run: (names: readonly string[] | undefined, returning: boolean) => Promise<number | unknown[]>,
    inspect: (names: readonly string[] | undefined, returning: boolean) => QueryInspection,
    held?: (names: readonly string[] | undefined, returning: boolean) => unknown,
  ) {
    super();
    this.#meta = meta;
    this.#run = run;
    this.#inspect = inspect;
    this.#held = held;
  }

  /** This write compiled once, to run with `param()` values: `run(values)` gives the row count. */
  prepare(): PreparedWrite<number, P> {
    if (!this.#held) throw new TypeError("this write can't be prepared");
    return this.#held(undefined, false) as PreparedWrite<number, P>;
  }

  inspect(): QueryInspection { return this.#inspect(undefined, false); }

  /** @internal */
  protected async execute(): Promise<number> { return (await this.#run(undefined, false)) as number; }

  /**
   * `RETURNING` the rows. Without columns the rows have the default selection; with columns, those
   * columns, the key and the helper fields, and the other fields raise `NotLoaded`. A relation or
   * path is an error: load it with `monorm.of(rows).load(...)`.
   */
  returning(): InspectedStatement<M["row"][], P>;
  returning<const C extends readonly OwnColumn<M>[]>(...columns: C): InspectedStatement<Narrow<M["row"], M, RootNames<C>>[], P>;
  returning(...columns: readonly unknown[]): InspectedStatement<unknown[], P> {
    return this.returningFields(returningNames(this.#meta, columns));
  }

  /** @internal */
  returningFields(names: readonly string[] | undefined): InspectedStatement<unknown[], P> {
    const held = this.#held;
    const rows = new InspectedStatement<unknown[], P>(
      async () => (await this.#run(names, true)) as unknown[],
      () => this.#inspect(names, true),
      (n) => this.returningFields(n),
      held && (() => held(names, true)),
    );
    return "operation" in this ? Object.assign(rows, { operation: (this as { operation?: unknown }).operation }) : rows;
  }
}

/** `insert(values)`: awaiting it gives the new instance. */
export class InsertOne<M extends ModelSpec, P = {}> extends Statement<M["row"]> {
  readonly #meta: ModelMeta;
  readonly #run: RunInsert;
  readonly #inspect: InspectInsert;
  readonly #held: HeldInsert | undefined;

  /** @internal */
  constructor(meta: ModelMeta, run: RunInsert, inspect: InspectInsert, held?: HeldInsert) {
    super();
    this.#meta = meta;
    this.#run = run;
    this.#inspect = inspect;
    this.#held = held;
  }

  /** This insert compiled once, to run with `param()` values: `run(values)` gives the new instance. */
  prepare(): PreparedWrite<M["row"], P> {
    if (!this.#held) throw new TypeError("this write can't be prepared");
    return this.#held(undefined, "one", undefined) as PreparedWrite<M["row"], P>;
  }

  inspect(): QueryInspection {
    return this.#inspect(undefined, true);
  }

  /** @internal */
  protected async execute(): Promise<M["row"]> {
    return ((await this.#run(undefined, true)) as M["row"][])[0]!;
  }

  /** The new instance with the columns, the key and the helper fields; the other fields
   * raise `NotLoaded`. A relation or path is an error: `monorm.of(row).load(...)`. */
  returning<const C extends readonly OwnColumn<M>[]>(...columns: C): InspectedStatement<Narrow<M["row"], M, RootNames<C>>, P>;
  returning(...columns: readonly unknown[]): InspectedStatement<unknown, P> {
    return this.returningFields(returningNames(this.#meta, columns));
  }

  /** @internal */
  returningFields(names: readonly string[] | undefined): InspectedStatement<unknown, P> {
    const held = this.#held;
    const row = new InspectedStatement<unknown, P>(
      async () => ((await this.#run(undefined, true, names)) as unknown[])[0],
      () => this.#inspect(undefined, true, names),
      (n) => this.returningFields(n),
      held && (() => held(undefined, "one", names)),
    );
    return "operation" in this ? Object.assign(row, { operation: (this as { operation?: unknown }).operation }) : row;
  }

  /** An upsert on the unique constraint of `columns`: awaiting it gives the
   * affected-row count (0 or 1), `.returning()` the row. */
  onConflict<U extends boolean>(
    columns: OwnColumn<M> | readonly OwnColumn<M>[],
    options: OnConflictOptions<M, U>,
  ): UpsertOne<M, [U] extends [true] ? M["row"] : M["row"] | null, P> {
    return new UpsertOne(this.#meta, this.#run, this.#inspect, conflictOf(this.#meta, toArray(columns), options as OnConflictOptions<ModelSpec>), this.#held);
  }
}

/** `insert(values).onConflict(...)`: awaiting it gives the affected-row count. */
export class UpsertOne<M extends ModelSpec, R, P = {}> extends Statement<number> {
  readonly #meta: ModelMeta;
  readonly #run: RunInsert;
  readonly #inspect: InspectInsert;
  readonly #conflict: Conflict;
  readonly #held: HeldInsert | undefined;

  /** @internal */
  constructor(meta: ModelMeta, run: RunInsert, inspect: InspectInsert, conflict: Conflict, held?: HeldInsert) {
    super();
    this.#meta = meta;
    this.#run = run;
    this.#inspect = inspect;
    this.#conflict = conflict;
    this.#held = held;
  }

  /** This upsert compiled once, to run with `param()` values: `run(values)` gives the row count.
   * The conflict fields are fixed. */
  prepare(): PreparedWrite<number, P> {
    if (!this.#held) throw new TypeError("this write can't be prepared");
    return this.#held(this.#conflict, "count", undefined) as PreparedWrite<number, P>;
  }

  inspect(): QueryInspection {
    return this.#inspect(this.#conflict, false);
  }

  /** @internal */
  protected async execute(): Promise<number> {
    return (await this.#run(this.#conflict, false)) as number;
  }

  /** `RETURNING` the row: the inserted or updated instance; `null` when
   * `{ update: false }` skipped the row. With columns, the row has those columns, the key
   * and the helper fields. */
  returning(): InspectedStatement<R, P>;
  returning<const C extends readonly OwnColumn<M>[]>(...columns: C): InspectedStatement<Narrow<M["row"], M, RootNames<C>> | Extract<R, null>, P>;
  returning(...columns: readonly unknown[]): InspectedStatement<unknown, P> {
    return this.returningFields(returningNames(this.#meta, columns));
  }

  /** @internal */
  returningFields(names: readonly string[] | undefined): InspectedStatement<unknown, P> {
    const held = this.#held;
    return new InspectedStatement<unknown, P>(
      async () => ((await this.#run(this.#conflict, true, names)) as unknown[])[0] ?? null,
      () => this.#inspect(this.#conflict, true, names),
      (n) => this.returningFields(n),
      held && (() => held(this.#conflict, "optional", names)),
    );
  }
}

/** `insertMany(rows)`: awaiting it gives the number of rows inserted or updated. */
export class InsertMany<M extends ModelSpec, P = {}> extends Statement<number> {
  readonly #meta: ModelMeta;
  readonly #run: RunInsert;
  readonly #inspect: InspectInsert;
  readonly #conflict: Conflict | undefined;
  readonly #held: HeldInsert | undefined;

  /** @internal */
  constructor(meta: ModelMeta, run: RunInsert, inspect: InspectInsert, conflict?: Conflict, held?: HeldInsert) {
    super();
    this.#meta = meta;
    this.#run = run;
    this.#inspect = inspect;
    this.#conflict = conflict;
    this.#held = held;
  }

  /** This batch insert compiled once, to run with `param()` values: `run(values)` gives the row count. */
  prepare(): PreparedWrite<number, P> {
    if (!this.#held) throw new TypeError("this write can't be prepared");
    return this.#held(this.#conflict, "count", undefined) as PreparedWrite<number, P>;
  }

  inspect(): QueryInspection {
    return this.#inspect(this.#conflict, false);
  }

  /** @internal */
  protected async execute(): Promise<number> {
    return (await this.#run(this.#conflict, false)) as number;
  }

  /** An upsert on the unique constraint of `columns`. */
  onConflict(columns: OwnColumn<M> | readonly OwnColumn<M>[], options: OnConflictOptions<M>): InsertMany<M, P> {
    if (this.#conflict) {
      throw new TypeError("onConflict() is already given");
    }
    return new InsertMany(this.#meta, this.#run, this.#inspect, conflictOf(this.#meta, toArray(columns), options as OnConflictOptions<ModelSpec>), this.#held);
  }

  /** `RETURNING` the rows in input order, with the columns, the key and the helper fields (by
   * default the default selection); rows that `{ update: false }` skipped are left out. */
  returning(): InspectedStatement<M["row"][], P>;
  returning<const C extends readonly OwnColumn<M>[]>(...columns: C): InspectedStatement<Narrow<M["row"], M, RootNames<C>>[], P>;
  returning(...columns: readonly unknown[]): InspectedStatement<unknown[], P> {
    return this.returningFields(returningNames(this.#meta, columns));
  }

  /** @internal */
  returningFields(names: readonly string[] | undefined): InspectedStatement<unknown[], P> {
    const held = this.#held;
    const rows = new InspectedStatement<unknown[], P>(
      async () => (await this.#run(this.#conflict, true, names)) as unknown[],
      () => this.#inspect(this.#conflict, true, names),
      (n) => this.returningFields(n),
      held && (() => held(this.#conflict, "list", names)),
    );
    return "operation" in this ? Object.assign(rows, { operation: (this as { operation?: unknown }).operation }) : rows;
  }
}

function db_wait(
  db: Database,
  f: (tx: NativeTransaction | null, allowed: readonly string[], trace: NativeTrace | null) => Promise<unknown>,
  key: readonly unknown[],
): Promise<unknown> {
  const allowed = allowedWrites();
  return db.send((tx, trace) => f(tx, allowed, trace), { key });
}

function conflictOf(meta: ModelMeta, columns: Conflict["columns"], options: OnConflictOptions<ModelSpec>): Conflict {
  const { updateValues } = options as { updateValues?: object };
  return { columns, options: updateValues ? { ...options, updateValues: adaptValues(meta, updateValues, "conflict writes") } as OnConflictOptions<ModelSpec> : options };
}

function toArray<T>(x: T | readonly T[]): readonly T[] {
  return Array.isArray(x) ? (x as readonly T[]) : [x as T];
}

function ownFields(meta: ModelMeta, cols: readonly unknown[], what: string): string[] {
  return cols.map((c) => {
    if (!(c instanceof Column) || c.root !== meta || c.path.length) {
      throw new TypeError(`${what} takes columns of ${meta.name}, got ${String(c)}`);
    }
    return c.field.ir;
  });
}

function count(n: number | null | ParamRef<string>, what: string): number | ParamRef<string> | undefined {
  if (n === null) {
    return undefined;
  }
  if (n instanceof ParamRef) {
    return n;
  }
  if (!Number.isSafeInteger(n) || n < 0) {
    throw new RangeError(`${what}() takes a non-negative integer, got ${String(n)}`);
  }
  return n;
}

function one<R>(meta: ModelMeta, objs: R[]): R {
  if (!objs.length) {
    throw new (meta.model.DoesNotExist)(`no ${meta.name} matches the query`);
  }
  if (objs.length > 1) {
    throw new (meta.model.MultipleObjectsReturned)(`more than one ${meta.name} matches the query`);
  }
  return objs[0]!;
}

/** The model object a value is, if any. */
function modelOf(x: unknown): boolean {
  return (x as { _meta?: { model?: unknown } })._meta?.model === x;
}

// -- prepared queries -------------------------------------------------------------------------------

/** One statement of a prepared query: its IR JSON and parameters, with the `param()`
 * slots to fill per call. The engine plans it once per engine and set of scope names
 * (`native`) and keeps the SQL text and the slot map. */
/** @internal */
export class Compiled {
  readonly json: string;
  readonly params: unknown[];
  readonly slots: [number, string, SlotTransform | undefined][];
  readonly names: Set<string>;
  private readonly declared: (string | null)[];
  private readonly natives = new WeakMap<object, Map<string, NativePreparedRead | NativePreparedWrite>>();

  /** `write`: an update or a delete, held by `prepareWrite`; a set value may be null. */
  constructor(ir: IR, params: SlotParams, private readonly write = false) {
    this.json = JSON.stringify(ir);
    this.params = [...params];
    this.slots = [];
    params.forEach((p, i) => {
      if (p instanceof Slot) {
        this.slots.push([i, p.name, p.transform]);
      }
    });
    this.names = new Set(this.slots.map(([, n]) => n));
    this.declared = params.map((p) => (p instanceof Slot ? p.type ?? null : null));
  }

  /** The engine's prepared read for these scope names (planned on first use). */
  native(engine: NativeInspector, scope: readonly string[]): NativePreparedRead {
    return this.held(engine, scope) as NativePreparedRead;
  }

  /** The engine's prepared write for these scope names (planned on first use). */
  nativeWrite(engine: NativeInspector, scope: readonly string[]): NativePreparedWrite {
    return this.held(engine, scope) as NativePreparedWrite;
  }

  private held(engine: NativeInspector, scope: readonly string[]): NativePreparedRead | NativePreparedWrite {
    let byScope = this.natives.get(engine);
    if (byScope === undefined) this.natives.set(engine, (byScope = new Map()));
    const key = scope.join("\0");
    let read = byScope.get(key);
    if (read === undefined) {
      let op = this.json;
      if (scope.length) {
        const index = JSON.stringify(scopeIndex(scope, this.params.length));
        op = `${op.slice(0, -1)},"scope":${index}}`;
      }
      const declared = [...this.declared, ...scope.filter((n) => !n.startsWith("!")).map(() => null)];
      read = call(() => (this.write ? engine.prepareWrite(op, declared.length, declared) : engine.prepareRead(op, declared.length, declared)));
      byScope.set(key, read);
    }
    return read;
  }

  /** The parameter list of a call with the scope values after it, and the scope names:
   * `values.scope` over the `scope()` context. */
  callValues(values: Record<string, unknown> | undefined, known: Set<string>): [unknown[], string[]] {
    const [rest, scope] = splitScope(values);
    const params = this.bind(rest, known);
    params.push(...scopeParams(scope));
    return [params, scopeShape(scope)];
  }

  /** Plans the statement now, so a shape that cannot become a slot fails at `prepare()`.
   * A scope that is not set yet waits for the first call. */
  validate(engine: NativeInspector): void {
    try {
      this.held(engine, scopeShape(currentScope()));
    } catch (e) {
      if (!(e instanceof QueryError) || !e.message.includes("which is not set")) throw e;
    }
  }

  bind(values: Record<string, unknown>, known: Set<string>): unknown[] {
    const missing = [...this.names].filter((n) => !(n in values));
    if (missing.length) {
      throw new TypeError(`missing values for ${missing.sort().join(", ")}`);
    }
    const unknown = Object.keys(values).filter((n) => !known.has(n));
    if (unknown.length) {
      throw new TypeError(`the prepared query has no param ${unknown.sort().join(", ")}`);
    }
    const params = [...this.params];
    for (const [i, name, transform] of this.slots) {
      const v = values[name];
      if (v === undefined || (v === null && !this.write)) {
        throw new TypeError(`param(${JSON.stringify(name)}) can't be ${v === null ? "null; compare with null (IS NULL) in the query itself" : "undefined"}`);
      }
      params[i] = slotValue(v, transform);
    }
    return params;
  }
}

/** @internal The values of a call without `scope`, and the scope values: `values.scope` over the `scope()` context. */
export function splitScope(values: Record<string, unknown> | undefined): [Record<string, unknown>, Readonly<Record<string, unknown>>] {
  if (values !== undefined && "scope" in values) {
    const { scope: given, ...rest } = values;
    if (given !== undefined && given !== null) {
      checkScope(given as Record<string, unknown>);
      return [rest, currentScope(given as Record<string, unknown>)];
    }
    return [rest, currentScope()];
  }
  return [values ?? {}, currentScope()];
}

/** The `scope.<name>` values of one call: they win over the `scope()` context. */
export type CallScope = { readonly scope?: Readonly<Record<string, unknown>> };

/** @internal */
export type Values<P> = [keyof P] extends [never] ? [values?: CallScope] : [values: { readonly [K in keyof P]: P[K] } & CallScope];

/**
 * A query compiled by `QuerySet.prepare()`. Each call skips building the query (the
 * expression tree, the IR and its JSON) and only binds the values.
 */
export class Prepared<M extends ModelSpec, R, P> {
  private readonly compiled = new Map<string, Compiled>();
  /** The names of the values each call takes. */
  readonly params: ReadonlySet<string>;

  /** @internal */
  constructor(private readonly qs: QuerySet<M, R>) {
    const select = this.statement("select");
    this.params = select.names;
    select.validate(inspector(qs.meta, qs.state.db));
  }

  private statement(kind: string): Compiled {
    let c = this.compiled.get(kind);
    if (!c) {
      let qs = this.qs;
      let op = "select";
      if (kind === "get") {
        qs["noCuts"]("get()");
        qs = qs.limit(2) as never;
      } else if (kind === "first") {
        qs = qs["firstRows"]();
      } else if (kind === "count" || kind === "exists") {
        op = kind;
      }
      const params = new SlotParams();
      c = new Compiled(qs.selectIr(op, params), params);
      this.compiled.set(kind, c);
    }
    return c;
  }

  private start(kind: string, values: Record<string, unknown> | undefined): Promise<unknown> {
    const c = this.statement(kind);
    const [params, scope] = c.callValues(values, this.params as Set<string>);
    checkRunnable(this.qs.meta, this.qs.state);
    return this.qs.db().runPrepared((engine) => c.native(engine, scope), params);
  }

  /** The rows. */
  require(): this & RequiredQuery {
    return new Prepared(this.qs.require()) as this & RequiredQuery;
  }

  async all(...[values]: Values<P>): Promise<R[]> {
    const res = (await this.start("select", values)) as NativeSelect;
    return this.qs.checkRows(new Builder(this.qs.db().registry, this.qs.state.db).select(res) as R[]);
  }

  async get(...[values]: Values<P>): Promise<RequiredResult<this, R>> {
    const res = (await this.start("get", values)) as NativeSelect;
    const rows = this.qs.checkRows(new Builder(this.qs.db().registry, this.qs.state.db).select(res) as R[]);
    return (rows.length ? one(this.qs.meta, rows) : null) as RequiredResult<this, R>;
  }

  async first(...[values]: Values<P>): Promise<RequiredResult<this, R>> {
    const res = (await this.start("first", values)) as NativeSelect;
    const rows = this.qs.checkRows(new Builder(this.qs.db().registry, this.qs.state.db).select(res) as R[]);
    return (rows[0] ?? null) as RequiredResult<this, R>;
  }

  async count(...[values]: Values<P>): Promise<number> {
    return (await this.start("count", values)) as number;
  }

  async exists(...[values]: Values<P>): Promise<boolean> {
    return (await this.start("exists", values)) as boolean;
  }

  /** Inspect the prepared SELECT with these bound values. */
  inspect(...[values]: Values<P>): QueryInspection {
    const c = this.statement("select");
    const [, scope] = c.callValues(values, this.params as Set<string>);
    return call(() => inspection(c.native(inspector(this.qs.meta, this.qs.state.db), scope).inspect()));
  }

  /** The SELECT for these values, parameters inlined (for debugging). */
  sql(...[values]: Values<P>): string {
    const c = this.statement("select");
    const [params, scope] = c.callValues(values, this.params as Set<string>);
    return call(() => c.native(this.qs.meta.registry.native(), scope).sql(params));
  }
}

// -- related sets -------------------------------------------------------------------------------------

/** A copied method keeps its home object, so `super` can't reach a mixed-in class; `fetch()` and `getOrInsert()` go through this instead. */
const SUPER: unique symbol = Symbol("monorm.super");

type DistributiveOmit<T, K extends PropertyKey> = T extends unknown ? Omit<T, K> : never;

/**
 * `user.posts`: the rows of a to-many relation of one instance, as a query set (filter,
 * order, count, ...). `insert()` fills in the key. After `load(User.posts)`,
 * `user.posts.cached` holds the loaded rows (the type has it only then), and `all()` on
 * the unchanged set gives them without a query.
 */
export class RelatedSet<M extends ModelSpec, L extends string = never> extends QuerySet<M> {
  /** @internal Where user code built this set: Bun gives the awaited set no caller frame. */
  site?: string | undefined;

  /** @internal */
  protected override clone(changes: Partial<QueryState>): this {
    const o = super.clone(changes);
    o.site = siteNow();
    return o;
  }

  /** @internal */
  readonly relation!: RelationMeta;
  /** @internal */
  readonly instance!: Record<PropertyKey, unknown>;
  /** @internal The prototype that `fetch()` and `getOrInsert()` continue on: the custom query-set class when mixed. */
  declare readonly [SUPER]: QuerySet<ModelSpec>;

  /** @internal */
  pristine(): boolean {
    const s = this.state;
    return s.filters.length === this.relation.to.length + this.relation.conditions.length && !s.order.length && s.limit === undefined && s.offset === undefined && !s.prefetch.length && !s.related.length && !this.annotations().length;
  }

  /** @internal */
  override async fetch(): Promise<M["row"][]> {
    const rows = loadedRows(this.instance, this.relation);
    if (rows !== undefined && this.pristine()) {
      return [...rows] as M["row"][];
    }
    if (debugging() && this.pristine()) {
      const owner = (this.instance.constructor as unknown as { meta: { name: string } }).meta.name;
      return relationLoad(owner, this.relation.name, "load", () => this[SUPER].fetch.call(this), this.site);
    }
    return this[SUPER].fetch.call(this);
  }

  private link(): Record<string, unknown> {
    const meta = this.meta;
    const owner = (this.instance.constructor as unknown as { meta: ModelMeta }).meta;
    const out: Record<string, unknown> = {};
    this.relation.to.forEach((to, i) => {
      out[meta.fieldByIr.get(to)!.name] = fieldValue(this.instance, owner.fieldByIr.get(this.relation.from[i]!)!.name);
    });
    for (const c of this.relation.conditions) {
      if (c.side === "target") out[meta.fieldByIr.get(c.field)!.name] = c.value;
    }
    return out;
  }

  /** Inserts a related row pointing at this instance. */
  override insert(values: DistributiveOmit<M["insert"], L>): InsertOne<M> {
    return new InsertOne(this.meta, (conflict, returning, names) => this.insertRows([{ ...values, ...this.link() }], conflict, returning, null, names), (conflict, returning, names) => this.inspectInsert([{ ...values, ...this.link() }], conflict, returning, null, names));
  }

  /** The related row matching `lookup`, or a new one pointing at this instance; the link
   * field is part of the lookup. */
  override getOrInsert(lookup: Partial<M["insert"]>, options?: { readonly defaults?: Partial<M["insert"]> }): Promise<[M["row"], boolean]> {
    return this[SUPER].getOrInsert.call(this, { ...lookup, ...this.link() } as Partial<M["insert"]>, options);
  }

  /** Inserts related rows pointing at this instance. */
  override insertMany(rows: readonly DistributiveOmit<M["insert"], L>[], options?: BatchOptions): InsertMany<M>;
  override insertMany(rows: RowsRef<any, any>, options?: BatchOptions): InsertMany<M>;
  override insertMany(rows: readonly DistributiveOmit<M["insert"], L>[], options: CopyOptions): Promise<number>;
  override insertMany(rows: readonly DistributiveOmit<M["insert"], L>[] | RowsRef<any, any>, options?: BatchOptions | CopyOptions): InsertMany<M> | Promise<number> {
    if (rows instanceof RowsRef) throw new TypeError("a related set can't prepare insertMany(param(...)); use the model's own insertMany");
    const link = this.link();
    const linked = rows.map((r) => ({ ...r, ...link }));
    if (options && "copy" in options && options.copy) {
      return this.copyRows(linked, options);
    }
    const batchSize = (options as BatchOptions | undefined)?.batchSize ?? null;
    return new InsertMany(this.meta, (conflict, returning, names) => this.insertRows(linked, conflict, returning, batchSize, names), (conflict, returning, names) => this.inspectInsert(linked, conflict, returning, batchSize, names));
  }

}

/** Options of a many-to-many `add()` / `set()`. */
export interface AddOptions {
  /** Values of other fields of the new join rows (`{ position: 1 }`). */
  readonly throughDefaults?: Readonly<Record<string, unknown>>;
}

function isPlainObject(x: unknown): boolean {
  return x !== null && typeof x === "object" && Object.getPrototypeOf(x) === Object.prototype;
}

/**
 * `post.tags`: the rows a many-to-many relation links to one instance: a query set over
 * the related model (through the join model) that also changes the links: `add()`,
 * `remove()`, `set()`, `clear()` and `insert()` write rows of the join model.
 */
export class ManyRelatedSet<M extends ModelSpec> extends QuerySet<M> {
  /** @internal Where user code built this set: Bun gives the awaited set no caller frame. */
  site?: string | undefined;

  /** @internal */
  protected override clone(changes: Partial<QueryState>): this {
    const o = super.clone(changes);
    o.site = siteNow();
    return o;
  }

  /** @internal */
  readonly relation!: RelationMeta;
  /** @internal */
  readonly instance!: Record<PropertyKey, unknown>;
  /** @internal The prototype that `fetch()` and `getOrInsert()` continue on: the custom query-set class when mixed. */
  declare readonly [SUPER]: QuerySet<ModelSpec>;

  /** @internal */
  override async fetch(): Promise<M["row"][]> {
    const rows = loadedRows(this.instance, this.relation);
    const s = this.state;
    const pristine = s.filters.length === 1 && !s.order.length && s.limit === undefined && s.offset === undefined && !s.prefetch.length && !s.related.length && !this.annotations().length;
    if (rows !== undefined && pristine) {
      return [...rows] as M["row"][];
    }
    if (debugging() && pristine) {
      const owner = (this.instance.constructor as unknown as { meta: { name: string } }).meta.name;
      return relationLoad(owner, this.relation.name, "load", () => this[SUPER].fetch.call(this), this.site);
    }
    return this[SUPER].fetch.call(this);
  }

  private get through(): ModelMeta {
    return this.meta.registry.get(this.relation.through!.model);
  }

  private key(): unknown {
    const owner = (this.instance.constructor as unknown as { meta: ModelMeta }).meta;
    return fieldValue(this.instance, owner.fieldByIr.get(this.relation.from[0]!)!.name);
  }

  /** The join rows of this instance. */
  private links(): QuerySet<ModelSpec> {
    const join = this.through;
    const source = join.column(join.fieldByIr.get(this.relation.through!.source)!);
    const db = this.state.db ?? (this.instance[DB] as Database | undefined);
    return join.objects.using(db).filter(source.eq(this.key() as never)) as never;
  }

  private targetColumn(): Column<unknown, string> {
    const join = this.through;
    return join.column(join.fieldByIr.get(this.relation.through!.target)!);
  }

  /** Keys of related instances (or the keys themselves). */
  private targetKeys(objs: readonly unknown[]): unknown[] {
    const to = this.meta.fieldByIr.get(this.relation.to[0]!)!.name;
    const keys: unknown[] = [];
    for (const o of objs) {
      if (o !== null && typeof o === "object" && !(o instanceof Date)) {
        const m = (o.constructor as { meta?: ModelMeta }).meta;
        if (m !== this.meta) {
          throw new TypeError(`${this.relation.name} links ${this.meta.name} rows, not ${String(o)}`);
        }
        keys.push(fieldValue(o, to));
      } else {
        keys.push(o);
      }
    }
    const seen = new Set<unknown>();
    return keys.filter((k) => {
      const id = typeof k === "number" ? BigInt(k) : k;
      if (seen.has(id)) {
        return false;
      }
      seen.add(id);
      return true;
    });
  }

  private forget(): void {
    // prefetched rows no longer match the links
    const loaded = this.instance[RELATED] as Record<string, unknown> | undefined;
    if (loaded) {
      delete loaded[this.relation.name];
    }
  }

  /**
   * Links the given instances (or keys); links that exist are left alone. An options
   * object as the last argument sets other fields of the new join rows:
   * `post.tags.add(tag, { throughDefaults: { position: 1 } })`.
   */
  add(...objs: readonly (M["data"] | In<M["pk"]>)[]): Promise<void>;
  add(...args: readonly [...(M["data"] | In<M["pk"]>)[], AddOptions]): Promise<void>;
  async add(...args: readonly unknown[]): Promise<void> {
    const last = args.at(-1);
    const options = isPlainObject(last) ? (last as AddOptions) : undefined;
    const unknown = Object.keys(options ?? {}).filter((k) => k !== "throughDefaults");
    if (unknown.length) {
      throw new TypeError(`add() options take throughDefaults only, got ${unknown.join(", ")}`);
    }
    const objs = options === undefined ? args : args.slice(0, -1);
    const extra = this.throughDefaults(options?.throughDefaults);
    const keys = this.targetKeys(objs);
    if (!keys.length) {
      return;
    }
    // Uploads run before the transaction opens, so none holds it; no new link, no upload.
    const prepared = (await this.hasNewLinks(keys, extra)) ? await prepareValues(this.through, extra) : extra;
    if (!this.hiddenLinks()) {
      await this.addLinks(keys, prepared);
      return;
    }
    await resolve(this.state.db ?? (this.instance[DB] as Database | undefined)).transaction(() => this.addLinks(keys, prepared), { savepoint: false });
  }

  /** Whether a write of `keys` inserts a join row; false lets it skip `prepare` of `extra`. A link that a delete rewrite hid is restored, not inserted. */
  private async hasNewLinks(keys: readonly unknown[], extra: Record<string, unknown>): Promise<boolean> {
    if (!Object.keys(extra).length) return true;
    const col = this.targetColumn();
    let links = this.links();
    const hidden = this.hiddenLinks();
    if (hidden) links = links.withoutDefaults(...(hidden.names as never[]));
    const have = (await links.filter(col.in(keys as never) as never).all()) as Record<string, unknown>[];
    const known = new Set(have.map((r) => String(r[col.field.name])));
    return keys.some((k) => !known.has(String(k)));
  }

  /** The delete-rewrite field of the join model and the names of the read defaults that hide its rewritten rows, from the neutral behavior records. */
  private hiddenLinks(): { field: Column<unknown, string>; names: string[] } | undefined {
    const join = this.through;
    const [rewrite] = join.registry.behaviorRecords("delete_rewrites", join.label);
    if (!rewrite) return undefined;
    const names = join.registry.behaviorRecords("read_defaults", join.label).filter((d) => d["source"] === rewrite["source"]).map((d) => d["name"] as string);
    return { field: join.column(join.fieldByIr.get(rewrite["field"] as string)!), names };
  }

  private async addLinks(keys: readonly unknown[], extra: Record<string, unknown>): Promise<void> {
    const col = this.targetColumn();
    const join = this.through;
    let links = this.links();
    const hidden = this.hiddenLinks();
    if (hidden) {
      links = links.withoutDefaults(...(hidden.names as never[]));
      const gone = (await links.filter(col.in(keys as never) as never, hidden.field.isNotNull() as never).all()) as Record<string, unknown>[];
      if (gone.length) {
        await links.filter(col.in(gone.map((r) => r[col.field.name]) as never) as never, hidden.field.isNotNull() as never).update({ [hidden.field.field.name]: null } as never);
      }
    }
    const have = (await links.filter(col.in(keys as never) as never).all()) as Record<string, unknown>[];
    const known = new Set(have.map((r) => String(r[col.field.name])));
    const source = join.fieldByIr.get(this.relation.through!.source)!.name;
    const rows = keys.filter((k) => !known.has(String(k))).map((k) => ({ ...extra, [source]: this.key(), [col.field.name]: k }));
    if (rows.length) {
      await this.links().insertMany(rows as never);
    }
    this.forget();
  }

  private throughDefaults(values: Readonly<Record<string, unknown>> | undefined): Record<string, unknown> {
    const join = this.through;
    const keys = new Set([this.relation.through!.source, this.relation.through!.target].map((ir) => join.fieldByIr.get(ir)!.name));
    for (const [name, rel] of join.relations) {
      if (rel.kind === "belongsTo" && (rel.from[0] === this.relation.through!.source || rel.from[0] === this.relation.through!.target)) {
        keys.add(name);
      }
    }
    const bad = Object.keys(values ?? {}).filter((k) => keys.has(k)).sort();
    if (bad.length) {
      throw new TypeError(`throughDefaults can't set the link's key ${bad.join(", ")}`);
    }
    const known = new Set([...[...join.fieldByIr.values()].map((f) => f.name), ...join.relations.keys()]);
    const unknown = Object.keys(values ?? {}).filter((k) => !known.has(k)).sort();
    if (unknown.length) {
      throw new TypeError(`throughDefaults: ${join.name} has no field ${unknown.join(", ")}`);
    }
    return { ...values };
  }

  /** Unlinks the given instances (or keys); gives the number of links removed. */
  async remove(...objs: readonly (M["data"] | In<M["pk"]>)[]): Promise<number> {
    const keys = this.targetKeys(objs);
    if (!keys.length) {
      return 0;
    }
    const n = await this.links().filter(this.targetColumn().in(keys as never) as never).delete();
    this.forget();
    return n;
  }

  /** Removes every link of this instance; gives how many there were. */
  async clear(): Promise<number> {
    const n = await this.links().delete();
    this.forget();
    return n;
  }

  /** Makes the given instances (or keys) exactly the linked ones, in one transaction;
   * `throughDefaults` sets other fields of the new join rows. */
  async set(objs: readonly (M["data"] | In<M["pk"]>)[], options?: AddOptions): Promise<void> {
    let extra = this.throughDefaults(options?.throughDefaults);
    const keys = this.targetKeys(objs);
    // Uploads run before the transaction opens, so none holds it; one call stores one value in every row.
    if (keys.length && (await this.hasNewLinks(keys, extra))) extra = await prepareValues(this.through, extra);
    await resolve(this.state.db ?? (this.instance[DB] as Database | undefined)).transaction(async () => {
      const target = this.targetColumn();
      await this.links().filter(differs(target, keys) as never).delete();
      if (keys.length) await this.addLinks(keys, extra);
    }, { savepoint: false });
  }

  /** Inserts a related row and links it, in one transaction. No `onConflict`: upsert
   * on the model's query set, then `add()`. */
  override insert(values: M["insert"]): InsertOne<M> {
    return new InsertOne(this.meta, async (conflict, _returning, names) => {
      if (conflict) {
        throw new TypeError(`${this.relation.name}.insert(...).onConflict() isn't supported; upsert with ${this.meta.name}.objects, then add()`);
      }
      const db = resolve(this.state.db ?? (this.instance[DB] as Database | undefined));
      const insert = new QuerySet<M>(this.meta).using(this.state.db ?? (this.instance[DB] as Database | undefined)).insert(values);
      if ("operation" in insert) await (insert as unknown as { prepare(): Promise<void> }).prepare(); // keeps the upload I/O out of the transaction
      return db.transaction(async () => {
        const obj = await (names ? insert.returningFields(names) : insert);
        await this.add(obj as never);
        return [obj];
      }, { savepoint: false });
    }, () => { throw new QueryError("inspect() cannot plan a many-to-many insert before its generated key is known; inspect the model insert and link operations separately"); });
  }

  /** Not supported: `getOrInsert()` on the model's query set, then `add()`. */
  override getOrInsert(): never {
    throw new TypeError(`${this.relation.name}.getOrInsert() isn't supported; use ${this.meta.name}.objects.getOrInsert(), then add()`);
  }

  /** Not supported: insert the rows, then link them with `add()`. */
  override insertMany(): never {
    throw new TypeError(`${this.relation.name}.insertMany() isn't supported; insert the rows, then link them with add()`);
  }
}

function loadedRows(instance: Record<PropertyKey, unknown>, rel: RelationMeta): unknown[] | undefined {
  const loaded = instance[RELATED] as Record<string, unknown> | undefined;
  return loaded && rel.name in loaded ? (loaded[rel.name] as unknown[]) : undefined;
}

/** `cached` is on the prototypes but not in the types: it exists only after
 * `load()`, whose row type adds it. */
for (const cls of [RelatedSet, ManyRelatedSet]) {
  Object.defineProperty(cls.prototype, "cached", {
    get(this: RelatedSet<ModelSpec>) {
      const rows = loadedRows(this.instance, this.relation);
      if (rows === undefined) {
        const owner = (this.instance.constructor as unknown as { meta: ModelMeta }).meta;
        throw new NotLoaded(`${owner.name}.${this.relation.name} was not prefetched`);
      }
      return [...rows];
    },
  });
}

type PrefetchOptions = { readonly using: Database; readonly withoutDefaults?: boolean | readonly string[] };

/**
 * The relation-only read of `BoundQuerySet` and `loadInstance`: relations onto
 * instances you already have, always by `IN (...)` query, with no query for the
 * instances themselves. Not public: `of(objs).load(...)` is the public form.
 */
export async function prefetch(
  instances: readonly object[],
  ...relations: readonly (LoadItem<ModelSpec> | PrefetchOptions)[]
): Promise<void> {
  const last = relations[relations.length - 1];
  const options = last !== undefined && !(last instanceof RelationPath) && !(last instanceof Column) && !(last instanceof QuerySet) && !(last instanceof Labeled) ? (last as PrefetchOptions) : undefined;
  const using = options?.using;
  const paths = options === undefined ? relations : relations.slice(0, -1);
  const objs = [...instances] as Record<PropertyKey, unknown>[];
  if (!objs.length || !paths.length) return;
  const meta = (objs[0]!.constructor as { meta?: ModelMeta }).meta;
  if (meta === undefined || objs.some((o) => (o.constructor as { meta?: ModelMeta }).meta !== meta)) {
    throw new TypeError("prefetch() takes instances of one model");
  }
  const db = resolve(using ?? (objs[0]![DB] as Database | undefined));
  if (using === undefined && objs.some((o) => resolve(o[DB] as Database | undefined) !== db)) {
    throw new QueryError("prefetch() takes instances from one database; pass using= to read another");
  }
  const loads = (meta.objects.load as (...r: unknown[]) => QuerySet<ModelSpec>)(...paths).state.loads ?? [];
  if (loads.some((i) => i instanceof Labeled)) {
    throw new TypeError("prefetch() loads relations; a labeled aggregate has nothing to prefetch");
  }
  if (loads.some((i) => i instanceof Column && !i.path.length)) {
    throw new TypeError("prefetch() loads relations; a column of the instances' own model has nothing to load");
  }
  const qs = (meta.objects as QuerySet<ModelSpec>).using(using).withPrefetch(derive(meta, loads, true).prefetch);
  checkRunnable(meta, qs.state);
  const withoutDefaults = options?.withoutDefaults;
  const bypassed = withoutDefaults === true
    ? qs.withoutDefaults()
    : Array.isArray(withoutDefaults) && withoutDefaults.length > 0
      ? qs.withoutDefaults(...withoutDefaults)
      : qs;
  const params: unknown[] = [];
  const ir = bypassed.selectIr("select", params);
  const keys: string[] = [];
  for (const node of prefetchTree(meta, qs.state.prefetch.map((p) => [[...p.path[PATH].path], p] as [string[], typeof p])).values()) {
    const rel = meta.relationByIr.get(node.relation)!;
    for (const from of [...rel.from, ...rel.conditions.filter((c) => c.side === "source").map((c) => c.field)]) {
      if (!keys.includes(from)) keys.push(from);
    }
  }
  const names = keys.map((k) => meta.fieldByIr.get(k)!.name);
  const rows = objs.map((o) => names.map((n) => fieldValue(o, n)));
  const [op, withParams] = withScope(JSON.stringify(ir), params);
  const res = await db.send((tx, trace) => db.engine.prefetch(op, withParams, keys, rows, tx, trace));
  new Builder(db.registry, using ?? (objs[0]![DB] as Database | undefined)).prefetched(meta, objs, res);
}

// `User.posts.objects`; the generated path types declare it per model.
Object.defineProperty(RelationPath.prototype, "objects", {
  get(this: RelationPath<ModelSpec, string, readonly Hop[]>) {
    const s = this[PATH];
    return ((s.root as ModelMeta).registry.get(s.target).objects as QuerySet<ModelSpec>).withVia(this);
  },
  configurable: true,
});

/** The `DELETE` of `qs` with the planner's delete rewrite off. */
export function hardDeleteStatement<M extends ModelSpec>(qs: QuerySet<M, any, any, any, any, any>): WriteStatement<M> {
  const plan = (returning: boolean, names: readonly string[] | undefined) => {
    const params: unknown[] = [];
    const ir: IR = { ...qs.mutationIr("delete", params), hard: true, returning };
    if (returning && names) ir["model_fields"] = names;
    return { ir, params };
  };
  return new WriteStatement<M>(qs.meta, (names, returning) => {
    const { ir, params } = plan(returning, names);
    return qs["write"](ir, params, returning, names);
  }, (names, returning) => {
    const { ir, params } = plan(returning, names);
    return qs["inspectIr"](ir, params);
  }, (names, returning) => {
    qs["db"]();
    const params = new SlotParams();
    const ir: IR = { ...qs.mutationIr("delete", params), hard: true, returning };
    if (returning && names) ir["model_fields"] = names;
    return prepareSet(qs as never, ir, params, returning);
  });
}

type QuerySetClass = new (meta: ModelMeta, state?: QueryState) => QuerySet<ModelSpec>;
/** On a relation-set class mixed with a query-set class: the relation-set base. */
const MIXED: unique symbol = Symbol("monorm.mixed");

/**
 * Makes `querySet` (a `QuerySet` subclass, or an arrow function that gives it) the class of
 * `model.objects`, of the query sets built from it and of the model's relation sets
 * (`user.posts`). A function is called on the first use of `model.objects`, so the
 * class's module can import the models module. Generated modules call this
 * for `--query-set Model=specifier#Export`.
 */
export function useQuerySet<M extends ModelSpec>(
  model: ModelClass<M>,
  querySet: (new (...args: never[]) => QuerySet<M>) | (() => new (...args: never[]) => QuerySet<M>),
): void {
  const apply = () => {
    const meta = model._meta;
    // an arrow function (no prototype) gives the class later; anything else must be one
    if ((querySet as { prototype?: unknown }).prototype !== undefined) checkQuerySet(meta, querySet);
    meta.resetQuerySet(querySet);
  };
  // a model of an app module exists only when every module of the project is there
  const pending = shellRegistry(model);
  if (pending) pending.afterFinish(apply);
  else apply();
}

/**
 * Gives the instances of `model` the methods of `methods` (a class, or an arrow function
 * that gives it). A function is called on the first instance, so the class's module can
 * import the models module. A method named like a field, a relation or a runtime member is
 * an error. Generated modules call this for `@@model_methods` and `--model-methods`.
 */
export function useModelMethods<M extends ModelSpec>(model: ModelClass<M>, methods: (new (...args: never[]) => object) | (() => new (...args: never[]) => object)): void {
  const pending = shellRegistry(model);
  if (pending) pending.afterFinish(() => model._meta.useModelMethods(methods));
  else model._meta.useModelMethods(methods);
}

function isQuerySetClass(x: unknown): boolean {
  return x === QuerySet || (typeof x === "function" && (x as { prototype?: unknown }).prototype instanceof QuerySet);
}

function checkQuerySet(meta: ModelMeta, cls: unknown): QuerySetClass {
  if (!isQuerySetClass(cls) || (cls as { prototype: unknown }).prototype instanceof RelatedSet || (cls as { prototype: unknown }).prototype instanceof ManyRelatedSet) {
    throw new TypeError(`${meta.name}: a query set class extends QuerySet, got ${String(cls)}`);
  }
  return cls as QuerySetClass;
}

function querySetClass(meta: ModelMeta): QuerySetClass {
  const user = userQuerySetClass(meta);
  const composed = extensionQuerySetClass(meta);
  const bottom = baseOfUserClass(user);
  if (bottom === (QuerySet as unknown)) return composed;
  linkQuerySetSuper(bottom);
  if (!meta.extensionMixins.length) return user;
  return (meta.composedSet ??= composeUserQuerySet(user, composed, bottom)) as QuerySetClass;
}

/** Each model owns its extension chain, even when models share a user class. */
function extensionQuerySetClass(meta: ModelMeta): QuerySetClass {
  return (meta.extensionSet ??= meta.extensionMixins.reduce<QuerySetClass>(
    (base, mixin) => checkQuerySet(meta, mixin(base as never)), QuerySet as unknown as QuerySetClass,
  )) as QuerySetClass;
}

/** Keep extension members visible on the model's prototype, below user overrides. */
function composeUserQuerySet(user: QuerySetClass, extensions: QuerySetClass, bottom: object): QuerySetClass {
  const owned = new Set<PropertyKey>();
  for (let cls: object = user; ; cls = Object.getPrototypeOf(cls) as object) {
    for (const key of Reflect.ownKeys((cls as { prototype: object }).prototype)) owned.add(key);
    if (cls === bottom) break;
  }
  const composed = class extends user {};
  for (let proto = extensions.prototype; proto !== QuerySet.prototype; proto = Object.getPrototypeOf(proto) as typeof proto) {
    for (const key of Reflect.ownKeys(proto)) {
      if (owned.has(key)) continue;
      Object.defineProperty(composed.prototype, key, Object.getOwnPropertyDescriptor(proto, key)!);
      owned.add(key);
    }
  }
  Object.defineProperty(composed.prototype, "constructor", { value: user, configurable: true, writable: true });
  return composed;
}

const linkedQuerySets = new WeakSet<object>();

// The class at the bottom of the user's inheritance chain (possibly already linked).
function baseOfUserClass(user: QuerySetClass): object {
  let bottom: object = user;
  while (bottom !== (QuerySet as unknown) && !linkedQuerySets.has(bottom) && Object.getPrototypeOf(bottom) !== QuerySet) bottom = Object.getPrototypeOf(bottom) as object;
  return bottom;
}

/** Route the user's `super` through the receiving model's extension chain. */
function linkQuerySetSuper(bottom: object): void {
  if (linkedQuerySets.has(bottom)) return;
  linkedQuerySets.add(bottom);
  Object.setPrototypeOf(bottom, new Proxy(QuerySet, {
    construct(_target, args, newTarget) {
      return Reflect.construct(extensionQuerySetClass(args[0] as ModelMeta), args, newTarget);
    },
  }));
  Object.setPrototypeOf((bottom as { prototype: object }).prototype, new Proxy(Object.create(QuerySet.prototype) as object, {
    get(target, key, receiver: QuerySet<ModelSpec>) {
      const meta = key === "meta" ? undefined : receiver.meta;
      return Reflect.get(meta === undefined ? target : extensionQuerySetClass(meta).prototype, key, receiver);
    },
  }));
}

function userQuerySetClass(meta: ModelMeta): QuerySetClass {
  const cls = meta.querySet;
  if (cls === undefined) return QuerySet as unknown as QuerySetClass;
  if (isQuerySetClass(cls)) return cls as QuerySetClass;
  const found = checkQuerySet(meta, (cls as () => unknown)());
  meta.querySet = found;
  return found;
}

for (const cls of [RelatedSet, ManyRelatedSet]) Object.defineProperty(cls.prototype, SUPER, { value: QuerySet.prototype });

/** `base` with the methods of the model's query-set class, built once per model. */
function relationSetClass<B extends typeof RelatedSet | typeof ManyRelatedSet>(base: B, meta: ModelMeta): B {
  const custom = querySetClass(meta);
  if (custom === (QuerySet as unknown)) return base;
  let cls = meta.relatedSets.get(base) as B | undefined;
  if (!cls) {
    const mixed = class extends custom {};
    for (const key of Reflect.ownKeys(base.prototype)) {
      if (key !== "constructor" && key !== SUPER) Object.defineProperty(mixed.prototype, key, Object.getOwnPropertyDescriptor(base.prototype, key)!);
    }
    Object.defineProperty(mixed.prototype, MIXED, { value: base });
    Object.defineProperty(mixed.prototype, SUPER, { value: custom.prototype });
    Object.defineProperty(mixed, "name", { value: `${meta.name}${base.name}` });
    cls = mixed as unknown as B;
    meta.relatedSets.set(base, cls);
  }
  return cls;
}

/** `instanceof RelatedSet` also holds for a relation set mixed with a query-set class. */
for (const cls of [RelatedSet, ManyRelatedSet]) {
  Object.defineProperty(cls, Symbol.hasInstance, {
    value(this: unknown, o: unknown): boolean {
      return Function.prototype[Symbol.hasInstance].call(this as never, o)
        || (o !== null && typeof o === "object" && (o as { [MIXED]?: unknown })[MIXED] === this);
    },
  });
}

function makeRelatedSet(rel: RelationMeta, instance: object): RelatedSet<ModelSpec, never> {
  const inst = instance as Record<PropertyKey, unknown>;
  const owner = (inst.constructor as unknown as { meta: ModelMeta }).meta;
  const target = owner.registry.get(rel.target);
  const filters = rel.to.map((to, i) => asCondition(target.column(target.fieldByIr.get(to)!).eq(fieldValue(inst, owner.fieldByIr.get(rel.from[i]!)!.name) as never)));
  for (const c of rel.conditions) {
    if (c.side === "target") {
      filters.push(asCondition(target.column(target.fieldByIr.get(c.field)!).eq(c.value as never)));
    } else {
      const matches = fieldValue(inst, owner.fieldByIr.get(c.field)!.name) === c.value;
      const pk = target.column(target.key[0]!);
      filters.push(asCondition(matches ? pk.isNotNull() : pk.in([])));
    }
  }
  const qs = new (relationSetClass(RelatedSet, target))<ModelSpec>(target, { ...EMPTY, filters, db: inst[DB] as Database | undefined });
  Object.assign(qs, { relation: rel, instance: inst });
  return qs as never;
}

function makeManyRelatedSet(rel: RelationMeta, instance: object): ManyRelatedSet<ModelSpec> {
  const inst = instance as Record<PropertyKey, unknown>;
  const owner = (inst.constructor as unknown as { meta: ModelMeta }).meta;
  const target = owner.registry.get(rel.target);
  const join = owner.registry.get(rel.through!.model);
  const source = join.column(join.fieldByIr.get(rel.through!.source)!);
  const tcol = join.column(join.fieldByIr.get(rel.through!.target)!);
  const to = target.column(target.fieldByIr.get(rel.to[0]!)!);
  const key = fieldValue(inst, owner.fieldByIr.get(rel.from[0]!)!.name);
  const cond = exists(join.objects.filter(source.eq(key as never) as never, tcol.eq(outer(to) as never) as never) as never);
  const qs = new (relationSetClass(ManyRelatedSet, target))<ModelSpec>(target, { ...EMPTY, filters: [cond], db: inst[DB] as Database | undefined });
  Object.assign(qs, { relation: rel, instance: inst });
  return qs;
}

registerQueries((meta) => new (querySetClass(meta))(meta), makeRelatedSet, makeManyRelatedSet, (name) => name in QuerySet.prototype);

// -- CTE / select hooks (cte.ts and select.ts register themselves) ---------------------------------

export interface CteOptions<N extends string, C, P, X extends string> {
  /** The recursive part, built from the CTE itself (`WITH RECURSIVE`). */
  readonly recursive?: (self: CteSelf<N, C>) => Subquery & CteQuery<P, X>;
  /** `UNION` instead of `UNION ALL` between the parts. */
  readonly distinct?: boolean;
  /** `MATERIALIZED` / `NOT MATERIALIZED`. */
  readonly materialized?: boolean;
}

/** A query usable as a CTE body. */
export interface CteQuery<P, X extends string> {
  /** @internal */
  readonly "~exists"?: [X, P];
  cteIr(params: unknown[], ctes: Ctes): IR;
}

let makeCte: (name: string, query: QuerySet<ModelSpec, unknown, string, unknown, string> | Select<ModelSpec, object, string, unknown, string, unknown>, options: CteOptions<string, unknown, unknown, string>) => Cte<string, unknown, ModelSpec | null>;
let makeSelect: (qs: QuerySet<ModelSpec, unknown, string, unknown, string>, items: object) => Select<ModelSpec, object, string, unknown, string, unknown>;
let isCte: (x: unknown) => x is Cte<string, unknown, ModelSpec | null>;

/** @internal */
export function registerCte(make: typeof makeCte, check: typeof isCte): void {
  makeCte = make;
  isCte = check;
}

/** @internal */
export function registerSelect(make: typeof makeSelect): void {
  makeSelect = make;
}

export type { ModelClass };
export { Condition };
