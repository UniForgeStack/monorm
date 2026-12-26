/**
 * Expressions for filters, ordering, `select()` and updates.
 *
 * `User.email` is a {@link Column}; `User.email.eq("a@b.c")` is a {@link Condition}.
 * `User.posts` is a {@link RelationPath} whose properties are the related model's
 * columns and relations, so `User.posts.createdAt.lt(yesterday)` is a condition on a
 * column reached through a relation. Nothing here talks to the database: expressions
 * compile to the IR the native engine plans (`crates/core/src/ir.rs`).
 *
 * Three type parameters ride along every expression, checked at compile time:
 *
 * * `T`: the value type (`string | null` for a nullable column);
 * * `S`: what the expression reads: the model names (and CTE names) its columns belong
 *   to, `^User` for `outer(User.id)`, and `*many` when it reads a to-many relation path
 *   outside an aggregate (fine in filters, rejected where it would repeat rows);
 * * `P`: the `param()` placeholders it uses, with their value types, for `prepare()`.
 */

import { Decimal } from "./decimal.js";
import { Duration } from "./duration.js";
import { QueryError } from "./errors.js";
import type { FieldMeta, Hop, In, JsonValue, ModelSpec } from "./meta.js";
import type { ModelMeta } from "./model.js";

export type IR = { [key: string]: unknown };

/** Marks expressions that read a to-many relation path outside an aggregate. */
export type Many = "*many";
/** `^User`: a column of an enclosing `User` query (`outer(User.id)`). */
export type OuterOf<S extends string> = `^${S}`;
/** `~User`: a column of the nearest `User` query, this one or an enclosing one: what an
 * `outer(User.id)` reference becomes one query up (`exists()`, `in()`, `asScalar()`). */
export type NearestOf<S extends string> = `~${S}`;
/** The scopes `outer()` references turn into one query up. */
export type ResolveOuter<X extends string> = X extends `^${infer R}` ? NearestOf<R> : never;

/** Values of numeric columns compare and combine with each other. */
type Numeric = number | bigint | Decimal;
/** The expression types a value of type `T` compares with. */
export type Compat<T> = [NonNullable<T>] extends [Numeric] ? Numeric | null : NonNullable<T> | null;

// -- compile context ------------------------------------------------------------------------

/** A source rows are read from: a model or a CTE. Compared by identity. */
export interface Source {
  readonly name: string;
}

/** Something that compiles to a CTE body: `QuerySet` / `Select`. */
export interface CteQuery {
  cteIr(params: unknown[], ctes: Ctes): IR;
}

/** A CTE as the compiler sees it. */
export interface CteLike extends Source {
  readonly cteKind: true;
  bodyIr(params: unknown[], ctes: Ctes): IR;
}

/** The CTEs one statement uses, in dependency order, compiled once each. */
export class Ctes {
  readonly items: [CteLike, IR][] = [];
  private readonly building: CteLike[] = [];

  use(cte: CteLike, params: unknown[]): void {
    for (const [c] of this.items) {
      if (c === cte) {
        return;
      }
      if (c.name === cte.name) {
        throw new QueryError(`two different CTEs are named ${JSON.stringify(cte.name)} in one query`);
      }
    }
    if (this.building.includes(cte)) {
      return; // the recursive part of `cte` reading `cte`
    }
    this.building.push(cte);
    try {
      this.items.push([cte, cte.bodyIr(params, this)]);
    } finally {
      this.building.pop();
    }
  }
}

/** Turns a `param()` value into the parameter. It gets `null` only with `takesNull`. */
export type SlotTransform = ((value: unknown) => unknown) & { readonly takesNull?: true };

/** The parameter for the `value` of a slot. */
export function slotValue(value: unknown, transform: SlotTransform | undefined): unknown {
  return transform && (value !== null || transform.takesNull) ? transform(value) : value;
}

/** A `param()` placeholder's slot in a prepared query's parameter list. */
export class Slot {
  constructor(
    readonly name: string,
    readonly transform: SlotTransform | undefined,
    /** The engine type name (`"float"`, `"big_int[]"`, ...) a `param(name, type)` declares. */
    readonly type?: string,
  ) {}
}

/** The parameter list of a query compiled by `prepare()`: the only one that takes
 * `param()` placeholders. */
export class SlotParams extends Array<unknown> {}

/**
 * Collects literal parameters and CTEs while compiling, and checks that every column
 * belongs to the query's root model (or CTE). `outer` is the enclosing query's context.
 */
export class IRContext {
  readonly ctes: Ctes;
  readonly windows: [WindowDef<string, object>, IR][] = [];
  private readonly owner: boolean;
  private readonly aliases = new Map<Alias, number>();

  constructor(
    readonly root: Source,
    readonly params: unknown[],
    readonly outer?: IRContext,
    ctes?: Ctes,
  ) {
    this.owner = outer === undefined && ctes === undefined;
    this.ctes = ctes ?? outer?.ctes ?? new Ctes();
  }

  /** The IR tags of a path's hops: 0 for an untagged hop, else the query-local number of its alias. */
  aliasTags(alias: readonly (Alias | undefined)[] | undefined): number[] | undefined {
    if (!alias?.some((a) => a !== undefined)) return undefined;
    return alias.map((a) => {
      if (a === undefined) return 0;
      let n = this.aliases.get(a);
      if (n === undefined) this.aliases.set(a, (n = this.aliases.size + 1));
      return n;
    });
  }

  param(value: unknown): IR {
    this.params.push(value);
    return { t: "param", i: this.params.length - 1 };
  }

  useCte(cte: CteLike): void {
    this.ctes.use(cte, this.params);
  }

  /** The name of `w` in this query's `WINDOW` clause (declared on first use). */
  windowName(w: WindowDef<string, object>): string {
    const i = this.windows.findIndex(([known]) => known === w);
    if (i >= 0) {
      return `w${i + 1}`;
    }
    const name = `w${this.windows.length + 1}`;
    this.windows.push([w, { name, ...w.specIr(this) }]);
    return name;
  }

  addWindows(ir: IR): void {
    if (this.windows.length) {
      ir["windows"] = this.windows.map(([, w]) => w);
    }
  }

  /** Declares the statement's CTEs (`WITH`), when this context compiles the whole
   * statement rather than a part of it. */
  finish(ir: IR): IR {
    if (this.owner && this.ctes.items.length) {
      ir["with"] = this.ctes.items.map(([, c]) => c);
    }
    return ir;
  }
}

// -- nodes --------------------------------------------------------------------------------------

export abstract class Node {
  /** @internal */
  abstract ir(ctx: IRContext): IR;
}

/** A plain value, or an expression of value type `T`. */
export type Operand<T, S extends string, P> = In<T> | Expression<Compat<T>, S, P>;

/** A `param()` placeholder, typed by what it is compared with or assigned to. */
export type ParamValues<N extends string, T> = { [K in N]: T };

/** What the JSON operators take: a JSON value, or the column of a typed `Json` field. The value type of a typed field
 * can hold a `Date` or a `Decimal`, so the generated column carries the mark `~json`. */
export type JsonSource<S extends string = never, P = {}> = Expression<JsonValue | null, S, P> | (Node & { readonly "~types"?: [any, S, P]; readonly "~json": true });

/**
 * A SQL value expression whose value type is `T`. Comparisons are methods (`eq`, `lt`,
 * ...): `.eq(null)` is `IS NULL`.
 */
export abstract class Expression<T, S extends string = never, P = {}> extends Node {
  /** @internal Phantom: the value type, scopes and params of the expression. */
  declare readonly "~types"?: [T, S, P];

  /** Names an expression for `load()`: `load(func.count(Post.comments).label("nComments"))` gives `post.nComments`. */
  label<const N extends string>(name: N): Labeled<T, N, S, P> {
    if (typeof name !== "string" || !/^[A-Za-z$][\w$]*$/.test(name)) {
      throw new TypeError(`label ${JSON.stringify(name)} must be an identifier not starting with '_'`);
    }
    return new Labeled(this, name);
  }

  // Comparisons ----------------------------------------------------------------------------

  eq<N extends string>(value: ParamRef<N>): Condition<S, P & ParamValues<N, In<NonNullable<T>>>>;
  eq<S2 extends string = never, P2 = {}>(value: Operand<T, S2, P2>): Condition<S | S2, P & P2>;
  eq(value: unknown): Condition<string, unknown> {
    return value === null ? new IsNull(this, false) : new Comparison("eq", this, wrap(value));
  }

  ne<N extends string>(value: ParamRef<N>): Condition<S, P & ParamValues<N, In<NonNullable<T>>>>;
  ne<S2 extends string = never, P2 = {}>(value: Operand<T, S2, P2>): Condition<S | S2, P & P2>;
  ne(value: unknown): Condition<string, unknown> {
    return value === null ? new IsNull(this, true) : new Comparison("ne", this, wrap(value));
  }

  lt<N extends string>(value: ParamRef<N>): Condition<S, P & ParamValues<N, In<NonNullable<T>>>>;
  lt<S2 extends string = never, P2 = {}>(value: Operand<NonNullable<T>, S2, P2>): Condition<S | S2, P & P2>;
  lt(value: unknown): Condition<string, unknown> {
    return new Comparison("lt", this, wrap(value));
  }

  lte<N extends string>(value: ParamRef<N>): Condition<S, P & ParamValues<N, In<NonNullable<T>>>>;
  lte<S2 extends string = never, P2 = {}>(value: Operand<NonNullable<T>, S2, P2>): Condition<S | S2, P & P2>;
  lte(value: unknown): Condition<string, unknown> {
    return new Comparison("le", this, wrap(value));
  }

  gt<N extends string>(value: ParamRef<N>): Condition<S, P & ParamValues<N, In<NonNullable<T>>>>;
  gt<S2 extends string = never, P2 = {}>(value: Operand<NonNullable<T>, S2, P2>): Condition<S | S2, P & P2>;
  gt(value: unknown): Condition<string, unknown> {
    return new Comparison("gt", this, wrap(value));
  }

  gte<N extends string>(value: ParamRef<N>): Condition<S, P & ParamValues<N, In<NonNullable<T>>>>;
  gte<S2 extends string = never, P2 = {}>(value: Operand<NonNullable<T>, S2, P2>): Condition<S | S2, P & P2>;
  gte(value: unknown): Condition<string, unknown> {
    return new Comparison("ge", this, wrap(value));
  }

  /** `IN (values)`, or `IN (SELECT ...)` for a one-column `select()`. An empty list is
   * false. */
  in<S2 extends string = never, P2 = {}>(
    values: readonly In<NonNullable<T>>[] | SingleColumn<Compat<T>, S2, P2>,
  ): Condition<S | S2, P & P2>;
  in<N extends string>(values: ParamRef<N>): Condition<S, P & ParamValues<N, readonly In<NonNullable<T>>[]>>;
  in(values: unknown): Condition<string, unknown> {
    return inValues(this, values, false);
  }

  /** `NOT IN (values)` / `NOT IN (SELECT ...)`. An empty list is true. */
  notIn<S2 extends string = never, P2 = {}>(
    values: readonly In<NonNullable<T>>[] | SingleColumn<Compat<T>, S2, P2>,
  ): Condition<S | S2, P & P2>;
  notIn<N extends string>(values: ParamRef<N>): Condition<S, P & ParamValues<N, readonly In<NonNullable<T>>[]>>;
  notIn(values: unknown): Condition<string, unknown> {
    return inValues(this, values, true);
  }

  isNull(): Condition<S, P> {
    return new IsNull(this, false);
  }

  isNotNull(): Condition<S, P> {
    return new IsNull(this, true);
  }

  between<S2 extends string = never, P2 = {}, S3 extends string = never, P3 = {}>(
    low: Operand<NonNullable<T>, S2, P2>,
    high: Operand<NonNullable<T>, S3, P3>,
  ): Condition<S | S2 | S3, P & P2 & P3> {
    return new Together([this.gte(low as never), this.lte(high as never)]) as never;
  }

  // String matching ------------------------------------------------------------------------

  like<N extends string>(this: Expression<string | null, S, P>, pattern: ParamRef<N>): Condition<S, P & ParamValues<N, string>>;
  like(this: Expression<string | null, S, P>, pattern: string): Condition<S, P>;
  like(pattern: string | ParamRef<string>): Condition<S, P> {
    return new Like(this, pattern, false);
  }

  ilike<N extends string>(this: Expression<string | null, S, P>, pattern: ParamRef<N>): Condition<S, P & ParamValues<N, string>>;
  ilike(this: Expression<string | null, S, P>, pattern: string): Condition<S, P>;
  ilike(pattern: string | ParamRef<string>): Condition<S, P> {
    return new Like(this, pattern, true);
  }

  /** `LIKE '%text%'`, `text` escaped. */
  contains<N extends string>(this: Expression<string | null, S, P>, text: ParamRef<N>): Condition<S, P & ParamValues<N, string>>;
  contains(this: Expression<string | null, S, P>, text: string): Condition<S, P>;
  contains(text: string | ParamRef<string>): Condition<S, P> {
    return new Like(this, pattern(text, (t) => `%${escapeLike(t)}%`), false);
  }

  icontains<N extends string>(this: Expression<string | null, S, P>, text: ParamRef<N>): Condition<S, P & ParamValues<N, string>>;
  icontains(this: Expression<string | null, S, P>, text: string): Condition<S, P>;
  icontains(text: string | ParamRef<string>): Condition<S, P> {
    return new Like(this, pattern(text, (t) => `%${escapeLike(t)}%`), true);
  }

  startsWith<N extends string>(this: Expression<string | null, S, P>, text: ParamRef<N>): Condition<S, P & ParamValues<N, string>>;
  startsWith(this: Expression<string | null, S, P>, text: string): Condition<S, P>;
  startsWith(text: string | ParamRef<string>): Condition<S, P> {
    return new Like(this, pattern(text, (t) => `${escapeLike(t)}%`), false);
  }

  endsWith<N extends string>(this: Expression<string | null, S, P>, text: ParamRef<N>): Condition<S, P & ParamValues<N, string>>;
  endsWith(this: Expression<string | null, S, P>, text: string): Condition<S, P>;
  endsWith(text: string | ParamRef<string>): Condition<S, P> {
    return new Like(this, pattern(text, (t) => `%${escapeLike(t)}`), false);
  }

  // Arrays -----------------------------------------------------------------------------------

  /** Array columns: `value` is one of the elements (`col @> ARRAY[value]`). */
  has<E, N extends string>(this: Expression<readonly E[] | null, S, P>, value: ParamRef<N>): Condition<S, P & ParamValues<N, In<E>>>;
  has<E>(this: Expression<readonly E[] | null, S, P>, value: In<E>): Condition<S, P>;
  has(value: unknown): Condition<S, P> {
    if (value instanceof ParamRef) {
      return new Comparison("contains", this, new Bound(value, (v) => [v]));
    }
    return new Comparison("contains", this, new Literal([value]));
  }

  /** Array columns: every one of `values` is an element (`col @> values`). */
  hasAll<E>(this: Expression<readonly E[] | null, S, P>, values: readonly In<E>[]): Condition<S, P> {
    return new Comparison("contains", this, new Literal([...values]));
  }

  /** Array columns: at least one of `values` is an element (`col && values`). */
  hasAny<E>(this: Expression<readonly E[] | null, S, P>, values: readonly In<E>[]): Condition<S, P> {
    return new Comparison("overlaps", this, new Literal([...values]));
  }

  /** Array columns: every element is one of `values` (`col <@ values`). */
  containedBy<E>(this: Expression<readonly E[] | null, S, P>, values: readonly In<E>[]): Condition<S, P> {
    return new Comparison("contained_by", this, new Literal([...values]));
  }

  /** Array columns: the element at SQL's 1-based `index` (`col[1]` is the first), `null`
   * out of range. PostgreSQL only. */
  element<E>(this: Expression<readonly E[] | null, S, P>, index: number): Func<E | null, S, P> {
    return new Func("element", [this, new Int(index)]);
  }

  // JSON -------------------------------------------------------------------------------------

  /** JSON columns: the value under each key or 0-based array index in turn
   * (`meta.get("tags", 0)` is `meta -> 'tags' -> 0`), `null` when absent. It compares as
   * JSON; `.asText()` reads it as text. PostgreSQL only. */
  get(this: JsonSource<S, P>, ...path: readonly (string | number)[]): JsonPath<S, P> {
    if (!path.length) {
      throw new TypeError("get() needs at least one key or index");
    }
    return this instanceof JsonPath ? this.extend(path) : new JsonPath(this, path, false);
  }

  /** JSON: the value contains `value` at the top level (`col @> value`). On a path: PostgreSQL only. */
  jsonContains(this: JsonSource<S, P>, value: Exclude<JsonValue, null> | ParamRef<string>): Condition<S, P> {
    return new Comparison("contains", this, jsonOperand(value, "jsonContains"));
  }

  /** JSON: `value` contains the value (`col <@ value`). On a path: PostgreSQL only. */
  jsonContainedBy(this: JsonSource<S, P>, value: Exclude<JsonValue, null> | ParamRef<string>): Condition<S, P> {
    return new Comparison("contained_by", this, jsonOperand(value, "jsonContainedBy"));
  }

  /** JSON: the object has the top-level key `key`, or the array the string element
   * (`col ? key`). On a path: PostgreSQL only. */
  hasKey(this: JsonSource<S, P>, key: string): Condition<S, P> {
    if (typeof key !== "string") {
      throw new TypeError(`hasKey() takes a string, got ${typeof key}`);
    }
    return new Comparison("has_key", this, new Literal(key));
  }

  /** JSON: every one of `keys` passes {@link hasKey} (`col ?& keys`); no keys is true. */
  hasKeys(this: JsonSource<S, P>, keys: readonly string[]): Condition<S, P> {
    return and(...jsonKeys(this, keys, "hasKeys")) as never;
  }

  /** JSON: some one of `keys` passes {@link hasKey} (`col ?| keys`); no keys is false. */
  hasAnyKeys(this: JsonSource<S, P>, keys: readonly string[]): Condition<S, P> {
    return or(...jsonKeys(this, keys, "hasAnyKeys")) as never;
  }

  /** JSON: `col || value`, the objects merged (the keys of `value` win) or the arrays
   * joined: `update({ meta: Post.meta.jsonMerge({ seen: true }) })`. PostgreSQL only. */
  jsonMerge<S2 extends string = never, P2 = {}>(
    this: JsonSource<S, P>,
    value: Exclude<JsonValue, null> | JsonSource<S2, P2>,
  ): Expression<JsonValue, S | S2, P & P2> {
    notNull(value, "jsonMerge");
    return new Arith("json_merge", this, value instanceof Node ? value : new Literal(value)) as never;
  }

  // Full-text search ---------------------------------------------------------------------------

  /** `vector @@ query`: the document matches the search. A plain string is
   * `plainto_tsquery(<config of the vector>, query)`. PostgreSQL only. */
  matches<S2 extends string = never, P2 = {}>(this: Expression<TsVector, S, P>, query: string | ParamRef<string> | Expression<TsQuery, S2, P2>): Condition<S | S2, P & P2> {
    if (typeof query === "string" || query instanceof ParamRef) {
      const config = this instanceof Func && this.name === "to_tsvector" && this.args.length === 2 ? this.args[0]! : undefined;
      query = new Func("plainto_tsquery", config === undefined ? [wrap(query)] : [config, wrap(query)]);
    }
    return new Comparison("match", this, query) as never;
  }

  // Strings ----------------------------------------------------------------------------------

  /** `this || other`: `null` when either side is `null`. {@link Functions.concat}
   * reads `null` as an empty string instead. */
  concat<U extends string | null, S2 extends string = never, P2 = {}>(this: Expression<U, S, P>, other: string | Expression<string, S2, P2>): Expression<string | Extract<U, null>, S | S2, P & P2>;
  concat<S2 extends string = never, P2 = {}>(this: Expression<string | null, S, P>, other: Operand<string, S2, P2>): Expression<string | null, S | S2, P & P2>;
  concat(other: unknown): unknown {
    return new Arith("concat", this, wrap(other));
  }

  // Arithmetic -------------------------------------------------------------------------------

  /** A `Date` plus a `Duration`, a `Duration` plus a `Date`, or a `Duration` plus a `Duration`. The result is `null` when an operand is. */
  add<N extends string>(this: Expression<Date | null, S, P>, value: ParamRef<N>): Expression<T, S, P & ParamValues<N, Duration>>;
  add<U extends Duration | null, S2 extends string = never, P2 = {}>(this: Expression<Date | null, S, P>, value: Duration | Expression<U, S2, P2>): Expression<Date | Extract<T, null> | Extract<U, null>, S | S2, P & P2>;
  add<U extends Date | null, S2 extends string = never, P2 = {}>(this: Expression<Duration | null, S, P>, value: Date | Expression<U, S2, P2>): Expression<Date | Extract<T, null> | Extract<U, null>, S | S2, P & P2>;
  add<N extends string>(value: ParamRef<N>): Expression<T, S, P & ParamValues<N, In<NonNullable<T>>>>;
  add<S2 extends string = never, P2 = {}>(value: Operand<NonNullable<T>, S2, P2>): Expression<T, S | S2, P & P2>;
  add(value: unknown): unknown {
    return new Arith("add", this, wrap(value));
  }

  /** A `Date` minus a `Duration` is a `Date`; a `Date` minus a `Date` is a `Duration`; a `Duration` minus a `Duration` is a `Duration`. */
  sub<N extends string>(this: Expression<Date | null, S, P>, value: ParamRef<N>): Expression<T, S, P & ParamValues<N, Duration>>;
  sub<U extends Date | null, S2 extends string = never, P2 = {}>(this: Expression<Date | null, S, P>, value: Date | Expression<U, S2, P2>): Expression<Duration | Extract<T, null> | Extract<U, null>, S | S2, P & P2>;
  sub<U extends Duration | null, S2 extends string = never, P2 = {}>(this: Expression<Date | null, S, P>, value: Duration | Expression<U, S2, P2>): Expression<Date | Extract<T, null> | Extract<U, null>, S | S2, P & P2>;
  sub<N extends string>(value: ParamRef<N>): Expression<T, S, P & ParamValues<N, In<NonNullable<T>>>>;
  sub<S2 extends string = never, P2 = {}>(value: Operand<NonNullable<T>, S2, P2>): Expression<T, S | S2, P & P2>;
  sub(value: unknown): unknown {
    return new Arith("sub", this, wrap(value));
  }

  /** A `Duration` times a number, rounded to the nearest microsecond. A number times a `Duration` is `durationExpr.mul(n)`. */
  mul<N extends string>(this: Expression<Duration | null, S, P>, value: ParamRef<N>): Expression<T, S, P & ParamValues<N, number>>;
  mul<U extends number | null, S2 extends string = never, P2 = {}>(this: Expression<Duration | null, S, P>, value: number | Expression<U, S2, P2>): Expression<Duration | Extract<T, null> | Extract<U, null>, S | S2, P & P2>;
  mul<N extends string>(value: ParamRef<N>): Expression<T, S, P & ParamValues<N, In<NonNullable<T>>>>;
  mul<S2 extends string = never, P2 = {}>(value: Operand<NonNullable<T>, S2, P2>): Expression<T, S | S2, P & P2>;
  mul(value: unknown): unknown {
    return new Arith("mul", this, wrap(value));
  }

  /** A `Duration` divided by a number, rounded to the nearest microsecond. */
  div<N extends string>(this: Expression<Duration | null, S, P>, value: ParamRef<N>): Expression<T, S, P & ParamValues<N, number>>;
  div<U extends number | null, S2 extends string = never, P2 = {}>(this: Expression<Duration | null, S, P>, value: number | Expression<U, S2, P2>): Expression<Duration | Extract<T, null> | Extract<U, null>, S | S2, P & P2>;
  div<N extends string>(value: ParamRef<N>): Expression<T, S, P & ParamValues<N, In<NonNullable<T>>>>;
  div<S2 extends string = never, P2 = {}>(value: Operand<NonNullable<T>, S2, P2>): Expression<T, S | S2, P & P2>;
  div(value: unknown): unknown {
    return new Arith("div", this, wrap(value));
  }

  // Ordering ---------------------------------------------------------------------------------

  /** Ascending; `{ nulls: "first" | "last" }` places NULLs (the database's default otherwise). */
  asc(options?: OrderOptions): Ordering<S, P> {
    return new Ordering(this, false, options?.nulls);
  }

  /** Descending; `{ nulls: "first" | "last" }` places NULLs (the database's default otherwise). */
  desc(options?: OrderOptions): Ordering<S, P> {
    return new Ordering(this, true, options?.nulls);
  }
}

/** A boolean condition. Combine with `.and()`, `.or()`, `.not()` or `and()` / `or()` /
 * `not()`. */
export abstract class Condition<S extends string = never, P = {}> extends Expression<boolean, S, P> {
  and<S2 extends string = never, P2 = {}>(other: Expression<boolean | null, S2, P2>): Condition<S | S2, P & P2> {
    return and(this, other) as never;
  }

  or<S2 extends string = never, P2 = {}>(other: Expression<boolean | null, S2, P2>): Condition<S | S2, P & P2> {
    return or(this, other) as never;
  }

  not(): Condition<S, P> {
    return not(this);
  }

  /** `(condition OR column IS NULL)`: a NULL row passes. Call it on one comparison (`eq`,
   * `ne`, `lt`, `gt`, `in`, `like`, `between`) of a nullable column, inside `not()`:
   * `not(x.gt(20).orNull())` is `NOT (x > 20 OR x IS NULL)`. */
  orNull(): Condition<S, P> {
    return or(this, ...nullTests(this.nullValues("orNull"), true)) as never;
  }

  /** `(condition AND column IS NOT NULL)`: a NULL row fails. Inside `not()` it keeps NULL
   * rows: `not(x.gt(20).andNotNull())` is `NOT (x > 20 AND x IS NOT NULL)`. */
  andNotNull(): Condition<S, P> {
    return and(this, ...nullTests(this.nullValues("andNotNull"), false)) as never;
  }

  /** @internal The nullable columns this condition compares, once each. */
  nullValues(method: string): Node[] {
    throw new TypeError(
      `${method}() applies to one comparison (eq, ne, lt, gt, in, like, between) of a column, not to ${describe(this)}; ` +
        "call it on the comparison itself, before you combine with and() / or() / not()",
    );
  }
}

const NEVER_NULL = new Set(["count", "now", "random", "row_number", "rank", "dense_rank", "percent_rank", "cume_dist", "ntile"]);
const ALWAYS_NULLABLE = new Set(["sum", "avg", "min", "max", "array_agg", "unnest", "lag", "lead", "first_value", "last_value", "nth_value"]);
const NULL_PRESERVING = new Set([
  "lower", "upper", "length", "concat", "trim", "ltrim", "rtrim", "replace", "substr", "split_part", "strpos", "cardinality",
  "abs", "to_tsvector", "to_tsquery", "plainto_tsquery", "websearch_to_tsquery", "ts_rank",
]); // prettier-ignore
export const AGGREGATES = new Set(["count", "sum", "avg", "min", "max", "array_agg"]);

/**
 * Whether the ORM cannot prove `node` non-null: the one rule behind the strict null rule and the
 * null methods. A column is nullable when its field is. A function is non-null when it is
 * `count()`, `now()` or a ranking function, a `coalesce` with a non-null argument, or one of a
 * closed list of null-preserving functions (`lower`, `concat`, `abs`, ...) of non-null arguments.
 * Every other function is nullable, `element` (an array index, NULL out of range) and the
 * aggregates included, and so are a scalar subquery, a JSON path, a `case()` with no default,
 * `div` and `mod` (SQLite divides by zero to NULL) and anything the ORM does not know.
 */
export function canBeNull(node: Node): boolean {
  if (node instanceof Column) return node.canBeNull();
  if (node instanceof Excluded || node instanceof Outer) return node.column.canBeNull();
  if (node instanceof Labeled) return canBeNull(node.expr);
  if (node instanceof Window) return canBeNull(node.func);
  if (node instanceof Literal) return node.value === null;
  if (node instanceof Bound || node instanceof Int || node instanceof Config || (node as { constant?: boolean }).constant) return false;
  if (node instanceof Func) {
    if (NEVER_NULL.has(node.name)) return false;
    if (ALWAYS_NULLABLE.has(node.name)) return true;
    if (node.name === "coalesce") return node.args.every(canBeNull);
    return !NULL_PRESERVING.has(node.name) || node.args.some(canBeNull);
  }
  if (node instanceof Case) {
    return node.fallback === undefined || node.fallback === null || canBeNull(node.fallback) || node.whens.some(([, v]) => canBeNull(v));
  }
  if (node instanceof Arith) return node.op === "div" || node.op === "mod" || canBeNull(node.left) || canBeNull(node.right);
  return true;
}

/** The values the strict rule checks. Arithmetic and the other values stay non-strict: the methods
 * apply to them and are never required. */
function isStrictValue(node: Node): boolean {
  return (
    (node instanceof Column ||
      node instanceof Func ||
      node instanceof Window ||
      node instanceof ScalarSubquery ||
      node instanceof Case ||
      node instanceof JsonPath ||
      node instanceof Outer ||
      node instanceof Excluded) &&
    canBeNull(node)
  );
}

/** The columns a value reads in the query's own scope: through functions, arithmetic, `case()`,
 * windows, labels and the conditions among them. An aggregate, a subquery and `outer()` read their
 * own scope. */
function leafColumns(node: Node): Column<unknown, string>[] {
  if (node instanceof Column) return [node];
  let children: readonly Node[] = [];
  if (node instanceof Func) children = AGGREGATES.has(node.name) ? [] : node.args;
  else if (node instanceof Window) children = [...node.func.args, ...node.partition];
  else if (node instanceof Case) children = [...node.whens.flat(), ...(node.fallback ? [node.fallback] : [])];
  else if (node instanceof Arith || node instanceof Comparison) children = [node.left, node.right];
  else if (node instanceof Labeled) children = [node.expr];
  else if (node instanceof JsonPath) children = [node.item];
  else if (node instanceof InList) children = [node.item, ...node.values];
  else if (node instanceof InSelect || node instanceof Like || node instanceof IsNull || node instanceof Not) children = [node.item];
  else if (node instanceof BoolOp) children = node.items;
  return children.flatMap(leafColumns);
}

/** Whether the value reads a column behind a to-one path: a missing related row reads as a NULL,
 * so the value is nullable and `ne` / `notIn` of it flip as a to-one column does. */
function isToOneValue(node: Node): boolean {
  return leafColumns(node).some((c) => c.toOne);
}

/** The NULL tests a null method adds for each value. Behind a to-one path the missing related
 * row counts as a NULL, so `orNull()` adds `NOT EXISTS (... col IS NOT NULL)`. */
function nullTests(values: readonly Node[], keepsNull: boolean): Condition<any, any>[] {
  const out: Condition<any, any>[] = [];
  for (const c of values) {
    const toOne = isToOneValue(c);
    if (keepsNull) {
      if (toOne) out.push(new Not(new IsNull(c, true)));
      else if (canBeNull(c)) out.push(new IsNull(c, false));
    } else if (canBeNull(c) || toOne) {
      out.push(new IsNull(c, true));
    }
  }
  return out;
}

/** The values among `nodes` that hold a NULL, once each; throws when none does. Behind a to-one
 * path the missing related row is a NULL. */
function nullableValues(method: string, nodes: readonly Node[]): Node[] {
  const out = new Map<string, Node>();
  for (const node of nodes) {
    if (canBeNull(node) || isToOneValue(node)) out.set(colKey(node), node);
  }
  if (!out.size) {
    throw new QueryError(`${method}() on ${nodes.map(describe).join(", ")}: the value is NOT NULL, so no row has a NULL to keep or drop`);
  }
  return [...out.values()];
}

/** The nullable values on any side of a comparison; a constant side adds none. */
function eitherSide(method: string, owner: Node, nodes: readonly Node[]): Node[] {
  if (!nodes.length) throw new TypeError(`${method}() applies to a comparison of a value, not to ${describe(owner)}`);
  return nullableValues(method, nodes);
}

/** A query used as a value: one column (`in()`, `asScalar()`). */
export interface Subquery {
  subqueryIr(ctx: IRContext, what: string): IR;
}

/** A `select()` of one column whose values have type `T`. */
export interface SingleColumn<T, S extends string, P> extends Subquery {
  /** @internal */
  readonly "~column"?: [T, S, P];
}

function inValues(item: Expression<unknown, string, unknown>, values: unknown, neg: boolean): Condition<string, unknown> {
  if (values instanceof ParamRef) {
    return new InParam(item, values, neg);
  }
  if (!Array.isArray(values)) {
    return new InSelect(item, values as Subquery, neg);
  }
  if (!values.length) {
    return new Const(neg, item);
  }
  return new InList(item, values.map(wrap), neg);
}

function notNull(value: unknown, method: string): void {
  if (value === null) {
    throw new TypeError(`${method}() takes a JSON value, not null`);
  }
}

/** A JSON value (or a `param()`) as the operand of a containment test. */
function jsonOperand(value: unknown, method: string): Node {
  notNull(value, method);
  if (value instanceof Node) {
    throw new TypeError(`${method}() takes a JSON value or a param(), not an expression`);
  }
  return wrap(value);
}

function jsonKeys(column: Node, keys: readonly string[], method: string): Condition<string, unknown>[] {
  if (typeof keys === "string" || !Array.isArray(keys)) {
    throw new TypeError(`${method}() takes an array of keys`);
  }
  return keys.map((k) => (column as Expression<JsonValue | null, string, unknown>).hasKey(k));
}

function escapeLike(text: string): string {
  return text.replace(/[\\%_]/g, (c) => `\\${c}`);
}

function pattern(text: string | ParamRef<string>, make: (text: string) => string): string | Bound {
  if (text instanceof ParamRef) {
    return new Bound(text, (v) => make(String(v)));
  }
  if (typeof text !== "string") {
    throw new TypeError(`expected a string, got ${typeof text}`);
  }
  return make(text);
}

/** A value as a node; a condition used as a value gets its path null rules applied, with no raise
 * (the strict rule runs where the condition is filtered on, not where it is read). */
function wrapValue(value: unknown): Node {
  const node = wrap(value);
  return node instanceof Condition ? resolveNullRule(node, false, false) : node;
}

/** A plain value or an expression, as a node. */
export function wrap(value: unknown): Node {
  if (value instanceof Node) {
    return value;
  }
  if (value instanceof ParamRef) {
    return new Bound(value, undefined);
  }
  if (value instanceof RelationPath) {
    throw new TypeError(`${String(value)} is a relation, not a value; compare one of its columns`);
  }
  return new Literal(value);
}

export class Literal extends Expression<unknown, never, {}> {
  constructor(readonly value: unknown) {
    super();
    if (value === undefined) {
      throw new TypeError("undefined is not a value; use null for NULL");
    }
  }

  ir(ctx: IRContext): IR {
    return ctx.param(this.value);
  }
}

/**
 * `param("name")`: a value given each time a prepared query runs. Its type comes from
 * what it is compared with, so `prepare()`'s calls are typed:
 *
 * ```ts
 * const byAuthor = Post.objects.filter(Post.authorId.eq(param("author"))).limit(param("n")).prepare();
 * await byAuthor.all({ author: 3n, n: 10 });
 * ```
 */
export class ParamRef<N extends string> {
  constructor(
    readonly name: N,
    /** The engine type name, where the query does not give the type (a `case()` of params). */
    readonly type?: string,
    /** @internal The field adapter's check of the value, in the place of the slot's own transform. */
    readonly adapt?: SlotTransform,
  ) {
    if (!/^[A-Za-z_$][\w$]*$/.test(name)) {
      throw new TypeError(`param() takes an identifier, got ${JSON.stringify(name)}`);
    }
    if (name === "scope") {
      throw new TypeError('param("scope") is reserved: `scope` carries the scope values of a call');
    }
  }

  /** @internal */
  slot(params: unknown[], transform?: SlotTransform): IR {
    if (!(params instanceof SlotParams)) {
      throw new QueryError(`param(${JSON.stringify(this.name)}) is a placeholder of a prepared query; call .prepare() on the query`);
    }
    params.push(new Slot(this.name, this.adapt ?? transform, this.type));
    return { t: "param", i: params.length - 1 };
  }

  toString(): string {
    return `param(${JSON.stringify(this.name)})`;
  }
}

export function param<N extends string>(name: N, type?: string): ParamRef<N>;
/** `param("rows", { fields })`: the rows of a prepared `insertMany()` or `updateMany()`. Each row of a
 * call has exactly these columns (`updateMany`: the primary key first). */
export function param<N extends string, const C extends readonly Column<any, any, any, any>[]>(name: N, options: { readonly fields: C }): RowsRef<N, C>;
export function param(name: string, arg?: string | { readonly fields: readonly Column<any, any, any, any>[] }): ParamRef<string> | RowsRef<string, readonly Column<any, any, any, any>[]> {
  if (arg !== undefined && typeof arg === "object") return new RowsRef(name, arg.fields);
  return new ParamRef(name, arg);
}

/** The row type of `param(name, { fields })`: each column's name with its value type. */
export type RowOf<C extends readonly Column<any, any, any, any>[]> = {
  [K in C[number] as K extends Column<any, any, infer N, any> ? N : never]: K extends Column<infer T, any, any, any> ? T : never;
};

/** `param(name, { fields })`: a list of rows in a prepared batch write. */
export class RowsRef<N extends string, C extends readonly Column<any, any, any, any>[]> {
  /** @internal Phantom: the row type. */
  declare readonly "~rows"?: RowOf<C>;

  constructor(
    readonly name: N,
    readonly fields: C,
  ) {
    new ParamRef(name); // the same name rules
    if (!fields.length) throw new TypeError(`param(${JSON.stringify(name)}, { fields }) needs at least one column`);
    if (new Set(fields.map((f) => f.field.ir)).size !== fields.length) throw new TypeError(`param(${JSON.stringify(name)}, { fields }) names a column twice`);
  }

  toString(): string {
    return `param(${JSON.stringify(this.name)}, { fields })`;
  }
}

/** A `param()` whose value goes through `transform` when bound (LIKE patterns, ...). */
class Bound extends Expression<unknown, never, {}> {
  constructor(
    readonly param: ParamRef<string>,
    readonly transform: ((value: unknown) => unknown) | undefined,
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    return this.param.slot(ctx.params, this.transform);
  }
}

/** `b` as a model when it is not `a` but stores its rows in the same table as `a`. */
function sameTable(a: Source, b: Source): ModelMeta | undefined {
  const table = (s: Source) => ("cteKind" in s ? undefined : (s as { table?: string }).table);
  return table(a) !== undefined && table(a) === table(b) ? (b as ModelMeta) : undefined;
}

/** A column of `root`'s model, or of a model reached from it through `path`. `N` is the
 * field's name and `H` the hops to its model, for `load()`'s row types. */
export class Column<T, S extends string = never, N extends string = string, H extends readonly Hop[] = readonly Hop[]> extends Expression<T, S, {}> {
  /** @internal Phantom: the field name and the hops. */
  declare readonly "~column"?: [N, H];
  /** @internal */
  constructor(
    readonly root: Source,
    readonly path: readonly string[],
    readonly field: FieldMeta,
    readonly text: string,
    /** @internal The null rule of the path the column was reached through. */
    readonly rule: NullRule | undefined = undefined,
    /** @internal Whether the last hop to the column is to-one, counted from the last to-many hop. */
    readonly toOne = false,
    /** @internal The `alias()` tag of each hop of the path (`undefined`: untagged). */
    readonly alias: readonly (Alias | undefined)[] | undefined = undefined,
  ) {
    super();
  }

  /** @internal The same column under the null rule of a path. */
  withRule(rule: NullRule | undefined): Column<T, S> {
    return rule === this.rule ? this : (new Column(this.root, this.path, this.field, this.text, rule, this.toOne, this.alias) as never);
  }

  /** @internal The column's name for the null rule: two aliases of a path are two columns. */
  get key(): string {
    return this.alias?.some((a) => a !== undefined) ? `${this.text}#${this.alias.map((a) => (a === undefined ? 0 : aliasId(a))).join(".")}` : this.text;
  }

  ir(ctx: IRContext): IR {
    if (this.root !== ctx.root) {
      const same = sameTable(this.root, ctx.root);
      if (same) {
        // Models on one table share their columns: the query's own model resolves the name.
        if (this.path.length > 0) {
          if (!same.relations.has(this.path[0]!)) throw new TypeError(`${same.name} has no relation ${JSON.stringify(this.path[0])}`);
          return { t: "col", path: [...this.path], name: this.field.ir };
        }
        return { t: "col", path: [], name: same.field(this.field.name).ir };
      }
      let hint = `reach it through a relation of ${ctx.root.name} instead`;
      for (let c = ctx.outer; c; c = c.outer) {
        if (c.root === this.root) {
          hint = `use outer(${this.text}) for a column of the enclosing query`;
          break;
        }
      }
      throw new QueryError(`${this.text} belongs to ${this.root.name}, not to a ${ctx.root.name} query; ${hint}`);
    }
    const tags = ctx.aliasTags(this.alias);
    return { t: "col", path: [...this.path], name: this.field.ir, ...(tags ? { alias: tags } : {}) };
  }

  /** @internal Whether the ORM cannot prove the column non-null. */
  canBeNull(): boolean {
    return this.field.nullable;
  }

  override toString(): string {
    return this.text;
  }
}

/** `excluded(Post.views)`: the value a conflicting insert proposed for a column, in
 * `insert(..., { onConflict, set: { views: Post.views.add(excluded(Post.views)) } })`. */
export class Excluded<T, S extends string> extends Expression<T, S, {}> {
  constructor(readonly column: Column<T, S>) {
    super();
    if (!(column instanceof Column) || column.path.length) {
      throw new TypeError(`excluded() takes a column of the inserted model, got ${String(column)}`);
    }
  }

  ir(ctx: IRContext): IR {
    this.column.ir(ctx); // checks the model
    return { t: "excluded", name: this.column.field.ir };
  }
}

export function excluded<T, S extends string>(column: Column<T, S>): Excluded<T, S> {
  return new Excluded(column);
}

/** `outer(User.id)`: a column of the enclosing `User` query, inside a subquery. */
export class Outer<T, S extends string> extends Expression<T, OuterOf<S>, {}> {
  constructor(readonly column: Column<T, S>) {
    super();
    if (!(column instanceof Column)) {
      throw new TypeError(`outer() takes a column of a model, got ${String(column)}`);
    }
    noAlias(column);
  }

  ir(ctx: IRContext): IR {
    let depth = 1;
    for (let c = ctx.outer; c; c = c.outer, depth++) {
      if (c.root === this.column.root) {
        return { t: "outer", depth, path: [...this.column.path], name: this.column.field.ir };
      }
    }
    throw new QueryError(`outer(${this.column.text}) is not a column of an enclosing query`);
  }
}

/**
 * A column of the enclosing query, inside a subquery (Django's `OuterRef`):
 *
 * ```ts
 * await User.objects.filter(exists(Post.objects.filter(Post.authorId.eq(outer(User.id))))).all();
 * ```
 *
 * It refers to the nearest enclosing query over the column's model. A path of to-one
 * relations reads a related row: `outer(Post.author.name)`.
 */
export function outer<T, S extends string>(column: Column<T, S> & (string extends S ? unknown : Many extends S ? never : unknown)): Outer<T, S> {
  return new Outer(column);
}

/** `qs.select({ x }).asScalar()`: a one-column subquery used as a value. */
export class ScalarSubquery<T, S extends string, P> extends Expression<T, S, P> {
  constructor(readonly query: Subquery) {
    super();
  }

  ir(ctx: IRContext): IR {
    return { t: "subquery", select: this.query.subqueryIr(ctx, "asScalar()") };
  }
}

/** `EXISTS (<query>)`: true when the query has a row. */
class Exists extends Condition<any, any> {
  constructor(readonly query: Subquery) {
    super();
  }

  ir(ctx: IRContext): IR {
    return { t: "exists", select: this.query.subqueryIr(ctx, "exists()") };
  }
}

/** A query `exists()` takes: its outer references `X` become scopes of the condition. */
export interface ExistsQuery<X extends string, P> extends Subquery {
  /** @internal */
  readonly "~exists"?: [X, P];
}

/** `EXISTS (<query>)`, a condition: true when the query has a row. Correlate it with
 * {@link outer}; negate it with `.not()`. */
export function exists<X extends string, P>(query: ExistsQuery<X, P>): Condition<ResolveOuter<X>, P> {
  if (!query || typeof (query as Partial<Subquery>).subqueryIr !== "function") {
    throw new TypeError("exists() takes a query set or a select()");
  }
  return new Exists(query) as never;
}

// -- functions --------------------------------------------------------------------------------

/** An expression with a name, for `load()`; build it with `expression.label(name)`. */
export class Labeled<T, N extends string = string, S extends string = never, P = {}> extends Node {
  /** @internal Phantom: the value type, the attribute name, scopes and params. */
  declare readonly "~labeled"?: [T, N, S, P];

  /** @internal */
  constructor(
    readonly expr: Expression<T, S, P>,
    readonly name: N,
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    return this.expr.ir(ctx);
  }
}

/** A SQL function call; build it with {@link func}. */
export class Func<T, S extends string = never, P = {}> extends Expression<T, S, P> {
  readonly args: readonly Node[];

  constructor(
    readonly name: string,
    args: readonly Node[] = [],
    readonly rel: RelationPath<ModelSpec, string, readonly Hop[]> | undefined = undefined,
    readonly distinct = false,
    filter: unknown = undefined,
    orderBy: unknown = undefined,
  ) {
    super();
    this.args = args.map(wrapValue);
    this.filter = filter === undefined ? undefined : resolveNullRule(asCondition(filter));
    this.order = orderings(orderBy);
  }

  /** @internal `ORDER BY` inside an `arrayAgg` call. */
  readonly order: readonly Ordering<string, unknown>[];

  /** @internal `FILTER (WHERE ...)` of an aggregate. */
  readonly filter: Node | undefined;

  ir(ctx: IRContext): IR {
    const ir: IR = { t: "func", name: this.name, args: this.args.map((a) => a.ir(ctx)) };
    if (this.rel) {
      if (this.rel[PATH].root !== ctx.root) {
        throw new QueryError(`${String(this.rel)} does not start at ${ctx.root.name}`);
      }
      noAlias(this.rel);
      ir["rel"] = [...this.rel[PATH].path];
    }
    if (this.distinct) {
      ir["distinct"] = true;
    }
    if (this.filter) {
      ir["filter"] = this.filter.ir(ctx);
    }
    if (this.order.length) {
      ir["order_by"] = this.order.map((o) => o.ir(ctx));
    }
    return ir;
  }

  /**
   * `<function> OVER (...)`: the function over a window of rows related to each row,
   * without grouping them.
   *
   * ```ts
   * func.rowNumber().over({ partitionBy: Post.authorId, orderBy: Post.views.desc() })
   * func.sum(Post.views).over({ orderBy: Post.createdAt, rows: [null, 0] })  // running total
   * const w = window({ partitionBy: Post.authorId, orderBy: Post.createdAt });   // shared
   * func.sum(Post.views).over(w)
   * ```
   *
   * Frames are `[start, end]`: `null` unbounded, `0` the current row, `-n` n preceding,
   * `n` n following. Over a {@link window}, `orderBy` and `rows` / `range` extend it
   * when it has none of its own; its partitioning is fixed.
   */
  over<S2 extends string = never, P2 = {}>(spec?: OverSpec<S2, P2>): Window<T, S | Exclude<S2, Many>, P & P2>;
  over<S2 extends string, P2, S3 extends string = never, P3 = {}>(
    window: WindowDef<S2, P2>,
    extend?: WindowExtend<S3, P3>,
  ): Window<T, S | S2 | S3, P & P2 & P3>;
  over(a?: unknown, b?: unknown): Window<T, string, unknown> {
    if (a instanceof WindowDef) {
      const ext = (b ?? {}) as WindowExtend<string, unknown>;
      const frame = frameIr(ext);
      if (ext.orderBy !== undefined && a.order.length) {
        throw new QueryError("over(window, { orderBy }) needs a window without its own orderBy");
      }
      if (frame && a.frame) {
        throw new QueryError("over(window, { rows / range }) needs a window without its own frame");
      }
      return new Window(this, a, [], orderings(ext.orderBy), frame);
    }
    const spec = (a ?? {}) as OverSpec<string, unknown>;
    return new Window(this, undefined, many(spec.partitionBy), orderings(spec.orderBy), frameIr(spec));
  }
}

/** `Post.meta.get("a", "b")`: a `jsonb` value inside a JSON column. */
export class JsonPath<S extends string = never, P = {}> extends Expression<JsonValue | null, S, P> {
  constructor(
    readonly item: Node,
    readonly path: readonly (string | number)[],
    readonly text: boolean,
  ) {
    super();
    for (const key of path) {
      if (typeof key !== "string" && !Number.isSafeInteger(key)) {
        throw new TypeError(`JSON path steps are string keys or integer indexes, got ${String(key)}`);
      }
    }
  }

  /** @internal */
  extend(path: readonly (string | number)[]): JsonPath<S, P> {
    if (this.text) {
      throw new TypeError("asText() ends a JSON path");
    }
    return new JsonPath(this.item, [...this.path, ...path], false);
  }

  /** The value as text (the last step is `->>`): a JSON string without quotes, so `like`,
   * `contains` and string functions work on it. */
  asText(): Expression<string | null, S, P> {
    return new JsonPath(this.item, this.path, true) as never;
  }

  ir(ctx: IRContext): IR {
    const ir: IR = { t: "json_path", item: this.item.ir(ctx), path: [...this.path] };
    if (this.text) {
      ir["text"] = true;
    }
    return ir;
  }
}

/** `func.case([cond, value], ..., { default })`: `CASE WHEN ... END`. */
export class Case<T, S extends string = never, P = {}> extends Expression<T, S, P> {
  readonly whens: readonly (readonly [Node, Node])[];
  readonly fallback: Node | undefined;

  constructor(branches: readonly unknown[], fallback: unknown) {
    super();
    if (!branches.length) {
      throw new TypeError("case() needs at least one [condition, value] branch");
    }
    this.whens = branches.map((b) => {
      if (!Array.isArray(b) || b.length !== 2) {
        throw new TypeError(`case() branches are [condition, value] pairs, got ${String(b)}`);
      }
      return [resolveNullRule(asCondition(b[0]), false, false), wrapValue(b[1])] as const;
    });
    this.fallback = fallback === undefined ? undefined : wrapValue(fallback);
  }

  ir(ctx: IRContext): IR {
    const ir: IR = { t: "case", whens: this.whens.map(([c, v]) => ({ cond: c.ir(ctx), value: v.ir(ctx) })) };
    if (this.fallback !== undefined) {
      ir["default"] = this.fallback.ir(ctx);
    }
    return ir;
  }
}

/** One `[condition, value]` branch of {@link Functions.case}. The condition is `unknown`
 * here so it gives no contextual type (that would widen its scope to `string`);
 * {@link CaseOf} checks it. */
export type CaseBranch = readonly [unknown, unknown];
/** The `Case` of these branches, or `never` when a condition is not a boolean expression. */
type CaseOf<Br extends CaseBranch, T, S extends string, P> = [Exclude<Br[0], Expression<boolean | null, string, unknown>>] extends [never]
  ? Case<T, S, P>
  : never;
/** The branches of `B`, with every condition that is not a boolean expression replaced by the
 * type a condition needs, so the call does not compile. */
type CaseChecked<B extends readonly unknown[]> = {
  [K in keyof B]: B[K] extends readonly [infer C, ...unknown[]]
    ? 0 extends 1 & C
      ? unknown
      : [Exclude<C, Expression<boolean | null, string, unknown>>] extends [never]
      ? unknown
      : readonly [never, unknown]
    : unknown;
};
/** The options of {@link Functions.case}: the value when no condition holds. */
export type CaseDefault = { readonly default: unknown };
/** The value type of a branch value: an expression's type, or a plain value's widened type. */
type CaseValue<V> = V extends Expression<infer T, string, unknown>
  ? T
  : V extends number
    ? number
    : V extends string
      ? string
      : V extends boolean
        ? boolean
        : V;
type ScopeOfNode<V> = V extends Expression<unknown, infer S, unknown> ? S : never;
type ParamsOfNode<V> = V extends Expression<unknown, string, infer P> ? P : {};
type CaseScope<B extends CaseBranch> = B extends unknown ? ScopeOfNode<B[0]> | ScopeOfNode<B[1]> : never;
type CaseParams<B extends CaseBranch> = UnionToIntersection<B extends unknown ? ParamsOfNode<B[0]> & ParamsOfNode<B[1]> : never>;

/** A window-only function (`rowNumber()`, `lag()`, ...): usable only with `.over()`. */
export class WindowFunc<T, S extends string = never, P = {}> {
  /** @internal */
  readonly func: Func<T, S, P>;

  constructor(name: string, args: readonly Node[] = []) {
    this.func = new Func(name, args);
  }

  over<S2 extends string = never, P2 = {}>(spec?: OverSpec<S2, P2>): Window<T, S | Exclude<S2, Many>, P & P2>;
  over<S2 extends string, P2, S3 extends string = never, P3 = {}>(
    window: WindowDef<S2, P2>,
    extend?: WindowExtend<S3, P3>,
  ): Window<T, S | S2 | S3, P & P2 & P3>;
  over(a?: unknown, b?: unknown): unknown {
    return (this.func.over as (a?: unknown, b?: unknown) => unknown).call(this.func, a, b);
  }
}

type Frame = readonly [number | null, number | null];
type OrderItems<S extends string, P> = Expression<unknown, S, P> | Ordering<S, P> | readonly (Expression<unknown, S, P> | Ordering<S, P>)[];

export interface WindowExtend<S extends string, P> {
  readonly orderBy?: OrderItems<S, P>;
  readonly rows?: Frame;
  readonly range?: Frame;
}

export interface OverSpec<S extends string, P> extends WindowExtend<S, P> {
  readonly partitionBy?: Expression<unknown, S, P> | readonly Expression<unknown, S, P>[];
}

function frameIr(spec: { readonly rows?: Frame; readonly range?: Frame }): IR | undefined {
  if (spec.rows && spec.range) {
    throw new QueryError("over() takes rows or range, not both");
  }
  const kind = spec.rows ? "rows" : spec.range ? "range" : undefined;
  if (!kind) {
    return undefined;
  }
  const [start, end] = (spec.rows ?? spec.range)!;
  for (const b of [start, end]) {
    if (b !== null && !Number.isInteger(b)) {
      throw new TypeError(`frame bounds are integers or null, got ${String(b)}`);
    }
  }
  return { kind, start, end };
}

function many<T>(items: T | readonly T[] | undefined): T[] {
  return items === undefined ? [] : Array.isArray(items) ? [...(items as readonly T[])] : [items as T];
}

/** Orderings from expressions (ascending) and orderings. */
export function orderings(items: unknown): Ordering<string, unknown>[] {
  return many(items).map((i) => {
    if (i instanceof Ordering) {
      return i;
    }
    if (i instanceof Expression) {
      return new Ordering(i, false);
    }
    throw new TypeError(`expected a column, an expression or an ordering, got ${String(i)}`);
  });
}

/**
 * A window definition several window functions of a query share: `WINDOW w1 AS (...)`.
 * Build it with {@link window}, use it with `func.sum(x).over(w)`.
 */
export class WindowDef<S extends string, P> {
  /** @internal */
  declare readonly "~types"?: [S, P];

  constructor(
    readonly partition: Node[],
    readonly order: Ordering<string, unknown>[],
    readonly frame: IR | undefined,
  ) {}

  /** @internal */
  specIr(ctx: IRContext): IR {
    const ir: IR = {};
    if (this.partition.length) {
      ir["partition_by"] = this.partition.map((p) => p.ir(ctx));
    }
    if (this.order.length) {
      ir["order_by"] = this.order.map((o) => o.ir(ctx));
    }
    if (this.frame) {
      ir["frame"] = this.frame;
    }
    return ir;
  }
}

/** A named window (`WINDOW w AS (PARTITION BY ... ORDER BY ...)`) for several window
 * functions to share. */
export function window<S extends string = never, P = {}>(spec: OverSpec<S, P>): WindowDef<Exclude<S, Many>, P> {
  return new WindowDef(many(spec.partitionBy), orderings(spec.orderBy), frameIr(spec));
}

/** `func.<name>(...).over(...)`: a window function call. */
export class Window<T, S extends string, P> extends Expression<T, S, P> {
  constructor(
    readonly func: Func<unknown, string, unknown>,
    readonly base: WindowDef<string, unknown> | undefined,
    readonly partition: Node[],
    readonly order: Ordering<string, unknown>[],
    readonly frame: IR | undefined,
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    const ir: IR = { t: "window", func: this.func.ir(ctx) };
    if (this.base) {
      ir["base"] = ctx.windowName(this.base as WindowDef<string, object>);
    }
    if (this.partition.length) {
      ir["partition_by"] = this.partition.map((p) => p.ir(ctx));
    }
    if (this.order.length) {
      ir["order_by"] = this.order.map((o) => o.ir(ctx));
    }
    if (this.frame) {
      ir["frame"] = this.frame;
    }
    return ir;
  }
}

/** An integer written into the SQL text (window function arguments). */
class Int extends Expression<number, never, {}> {
  constructor(readonly value: number) {
    super();
    if (!Number.isSafeInteger(value)) {
      throw new TypeError(`expected an integer, got ${String(value)}`);
    }
  }

  ir(): IR {
    return { t: "int", value: this.value };
  }
}

type Num = number | bigint | Decimal;
/** The type of a `tsvector` expression (`func.toTsvector`): only for typing. */
export interface TsVector {
  readonly "~tsvector": true;
}
/** The type of a `tsquery` expression (`func.toTsquery`, ...): only for typing. */
export interface TsQuery {
  readonly "~tsquery": true;
}

/** A text search configuration (`'english'::regconfig`), written into the SQL so the
 * expression matches an expression index. */
class Config extends Expression<never, never, {}> {
  constructor(readonly value: string) {
    super();
    if (typeof value !== "string") {
      throw new TypeError(`a text search configuration is a name, got ${typeof value}`);
    }
  }

  ir(): IR {
    return { t: "text", value: this.value };
  }
}

type SearchArgs<S extends string, P> = [text: string | Expression<string | null, S, P>] | [config: string, text: string | Expression<string | null, S, P>];
function search(args: readonly unknown[]): Node[] {
  return args.length === 2 ? [new Config(args[0] as string), wrap(args[1])] : [wrap(args[0])];
}
/** Options of an aggregate: `DISTINCT`, and `FILTER (WHERE filter)` (only the rows
 * where `filter` holds). */
export interface AggregateOptions<S extends string, P> {
  readonly distinct?: boolean;
  readonly filter?: Expression<boolean | null, S, P>;
}
/** Options of `arrayAgg`: {@link AggregateOptions} and the order of the elements. */
export interface ArrayAggOptions<S extends string, P, S2 extends string, P2> extends AggregateOptions<S, P> {
  readonly orderBy?: Expression<unknown, S2, P2> | Ordering<S2, P2> | readonly (Expression<unknown, S2, P2> | Ordering<S2, P2>)[];
}
type AnyExpr<T, S extends string, P> = Expression<T, S, P>;
/** `SUM` of integers is a `bigint` (cast so); of floats a number; of decimals a Decimal; of durations a Duration. */
type SumOf<T> = [NonNullable<T>] extends [number | bigint] ? (number extends NonNullable<T> ? number | bigint : bigint) : NonNullable<T>;

/**
 * `func.count(...)`, `func.sum(...)`, ...: SQL functions as expressions.
 *
 * An aggregate over a relation path is computed per row of the query in a correlated
 * subquery: `func.count(User.posts)` is each user's number of posts. Over the model's
 * own columns, aggregates summarize the rows of each `groupBy()` group (or all rows).
 */
class Functions {
  /** `COUNT(*)` without argument, `COUNT(expr)` (non-null values), or the rows of a
   * relation: `func.count(User.posts)`. */
  count(): Func<bigint>;
  count<S2 extends string, P2>(options: AggregateOptions<S2, P2>): Func<bigint, Exclude<S2, Many>, P2>;
  count<S extends string, P, S2 extends string = never, P2 = {}>(
    what: Expression<unknown, S, P> | RelationPath<ModelSpec, S, readonly Hop[]>,
    options?: AggregateOptions<S2, P2>,
  ): Func<bigint, Exclude<S | S2, Many>, P & P2>;
  count(what?: unknown, options?: AggregateOptions<string, unknown>): Func<bigint, string, unknown> {
    if (what !== undefined && !(what instanceof Node) && !(what instanceof RelationPath)) {
      return this.count(undefined as never, what as AggregateOptions<string, unknown>) as never;
    }
    if (what instanceof RelationPath) {
      return new Func("count", [], what, false, options?.filter);
    }
    return new Func("count", what === undefined ? [] : [wrap(what)], undefined, options?.distinct ?? false, options?.filter) as never;
  }

  /** `SUM`; integer sums come back as `bigint` (cast to bigint). */
  sum<T extends Num | Duration | null, S extends string, P, S2 extends string = never, P2 = {}>(
    expr: AnyExpr<T, S, P>,
    options?: AggregateOptions<S2, P2>,
  ): Func<SumOf<T> | null, Exclude<S | S2, Many>, P & P2> {
    return new Func("sum", [expr], undefined, options?.distinct ?? false, options?.filter);
  }

  /** `AVG`: a number, a `Decimal` for decimal columns (exact), a `Duration` (rounded to whole microseconds) for duration columns. */
  avg<T extends Num | Duration | null, S extends string, P, S2 extends string = never, P2 = {}>(
    expr: AnyExpr<T, S, P>,
    options?: AggregateOptions<S2, P2>,
  ): Func<([NonNullable<T>] extends [Decimal] ? Decimal : [NonNullable<T>] extends [Duration] ? Duration : number) | null, Exclude<S | S2, Many>, P & P2> {
    return new Func("avg", [expr], undefined, options?.distinct ?? false, options?.filter);
  }

  /**
   * `ARRAY_AGG(expr [ORDER BY ...])`: the values as an array, `null` values included.
   * `null` (not `[]`) over no rows. `orderBy` fixes the order of the elements; with
   * `distinct` it must use the same expression. Not for array columns; PostgreSQL only.
   */
  arrayAgg<T, S extends string, P, S2 extends string = never, P2 = {}, S3 extends string = never, P3 = {}>(
    expr: AnyExpr<T, S, P>,
    options?: ArrayAggOptions<S2, P2, S3, P3>,
  ): Func<T[] | null, Exclude<S | S2 | S3, Many>, P & P2 & P3> {
    return new Func("array_agg", [expr], undefined, options?.distinct ?? false, options?.filter, options?.orderBy);
  }

  min<T, S extends string, P, S2 extends string = never, P2 = {}>(
    expr: AnyExpr<T, S, P>,
    options?: { readonly filter?: Expression<boolean | null, S2, P2> },
  ): Func<T | null, Exclude<S | S2, Many>, P & P2> {
    return new Func("min", [expr], undefined, false, options?.filter);
  }

  max<T, S extends string, P, S2 extends string = never, P2 = {}>(
    expr: AnyExpr<T, S, P>,
    options?: { readonly filter?: Expression<boolean | null, S2, P2> },
  ): Func<T | null, Exclude<S | S2, Many>, P & P2> {
    return new Func("max", [expr], undefined, false, options?.filter);
  }

  lower<T extends string | null, S extends string, P>(expr: AnyExpr<T, S, P>): Func<T, S, P> {
    return new Func("lower", [expr]);
  }

  upper<T extends string | null, S extends string, P>(expr: AnyExpr<T, S, P>): Func<T, S, P> {
    return new Func("upper", [expr]);
  }

  length<T extends string | null, S extends string, P>(expr: AnyExpr<T, S, P>): Func<number | Extract<T, null>, S, P> {
    return new Func("length", [expr]);
  }

  /** The number of elements of an array. */
  cardinality<T extends readonly unknown[] | null, S extends string, P>(expr: AnyExpr<T, S, P>): Func<number | Extract<T, null>, S, P> {
    return new Func("cardinality", [expr]);
  }

  /** One row for each element of an array. Only a `select()` column; PostgreSQL only. */
  unnest<E, S extends string, P>(expr: AnyExpr<readonly E[] | null, S, P>): Func<E, S, P> {
    return new Func("unnest", [expr]);
  }

  /** `CONCAT(...)`: the parts as text, a `null` part as an empty string.
   * `a.concat(b)` (`a || b`) is `null` when either side is `null`. */
  concat<S extends string = never, P = {}>(...parts: readonly (string | Expression<unknown, S, P>)[]): Func<string, S, P> {
    if (parts.length === 0) {
      throw new TypeError("concat() needs at least one part");
    }
    return new Func("concat", parts.map((p) => wrap(p)));
  }

  /** Without leading and trailing spaces. */
  trim<T extends string | null, S extends string, P>(expr: AnyExpr<T, S, P>): Func<T, S, P> {
    return new Func("trim", [expr]);
  }

  /** Without leading spaces. */
  ltrim<T extends string | null, S extends string, P>(expr: AnyExpr<T, S, P>): Func<T, S, P> {
    return new Func("ltrim", [expr]);
  }

  /** Without trailing spaces. */
  rtrim<T extends string | null, S extends string, P>(expr: AnyExpr<T, S, P>): Func<T, S, P> {
    return new Func("rtrim", [expr]);
  }

  /** Every `old` in `expr` replaced by `replacement`. */
  replace<T extends string | null, S extends string, P, S2 extends string = never, P2 = {}, S3 extends string = never, P3 = {}>(
    expr: AnyExpr<T, S, P>,
    old: Operand<string, S2, P2>,
    replacement: Operand<string, S3, P3>,
  ): Func<T, S | S2 | S3, P & P2 & P3> {
    return new Func("replace", [expr, wrap(old), wrap(replacement)]);
  }

  /** The characters from the 1-based `start` (at least 1), `length` of them (at least 0; default: all). */
  substr<T extends string | null, S extends string, P, S2 extends string = never, P2 = {}, S3 extends string = never, P3 = {}>(
    expr: AnyExpr<T, S, P>,
    start: number | AnyExpr<number | null, S2, P2>,
    length?: number | AnyExpr<number | null, S3, P3>,
  ): Func<T, S | S2 | S3, P & P2 & P3> {
    const num = (v: number | AnyExpr<number | null, any, any>) => (typeof v === "number" ? new Int(v) : v);
    return new Func("substr", length === undefined ? [expr, num(start)] : [expr, num(start), num(length)]);
  }

  /** The `n`-th (1-based) piece of `expr` split at `delimiter`; PostgreSQL only. */
  splitPart<T extends string | null, S extends string, P, S2 extends string = never, P2 = {}, S3 extends string = never, P3 = {}>(
    expr: AnyExpr<T, S, P>,
    delimiter: Operand<string, S2, P2>,
    n: number | AnyExpr<number | null, S3, P3>,
  ): Func<T, S | S2 | S3, P & P2 & P3> {
    return new Func("split_part", [expr, wrap(delimiter), typeof n === "number" ? new Int(n) : n]);
  }

  /** A random number from 0 up to 1, new for each row. */
  random(): Func<number> {
    return new Func("random");
  }

  /** The 1-based position of the first `part` in `expr`, 0 if absent (`STRPOS`; `INSTR`
   * on SQLite). */
  strpos<T extends string | null, S extends string, P, S2 extends string = never, P2 = {}>(
    expr: AnyExpr<T, S, P>,
    part: Operand<string, S2, P2>,
  ): Func<number | Extract<T, null>, S | S2, P & P2> {
    return new Func("strpos", [expr, wrap(part)]);
  }

  abs<T extends Num | null, S extends string, P>(expr: AnyExpr<T, S, P>): Func<T, S, P> {
    return new Func("abs", [expr]);
  }

  /** The first non-null of `expr` and `fallback`. */
  coalesce<T, S extends string, P, S2 extends string = never, P2 = {}>(
    expr: AnyExpr<T, S, P>,
    fallback: Operand<NonNullable<T>, S2, P2>,
  ): Func<NonNullable<T> | Extract<typeof fallback, null>, S | S2, P & P2> {
    return new Func("coalesce", [expr, wrap(fallback)]);
  }

  now(): Func<Date> {
    return new Func("now");
  }

  // Full-text search, PostgreSQL only. An optional first argument names the text search
  // configuration ("english"); without it the server's default applies.

  /** `to_tsvector([config,] document)`: the document's normalized words. Index it with
   * `@@index([sql("to_tsvector('english', title)")], type: Gin)`. */
  toTsvector<S extends string = never, P = {}>(...args: SearchArgs<S, P>): Func<TsVector, S, P> {
    return new Func("to_tsvector", search(args));
  }

  /** `to_tsquery([config,] query)`: a query in tsquery syntax (`"cat & !dog"`). */
  toTsquery<S extends string = never, P = {}>(...args: SearchArgs<S, P>): Func<TsQuery, S, P> {
    return new Func("to_tsquery", search(args));
  }

  /** `plainto_tsquery([config,] text)`: every word of plain text. */
  plaintoTsquery<S extends string = never, P = {}>(...args: SearchArgs<S, P>): Func<TsQuery, S, P> {
    return new Func("plainto_tsquery", search(args));
  }

  /** `websearch_to_tsquery([config,] text)`: search-engine syntax (`"cat -dog"`, `or`,
   * quoted phrases). */
  websearchToTsquery<S extends string = never, P = {}>(...args: SearchArgs<S, P>): Func<TsQuery, S, P> {
    return new Func("websearch_to_tsquery", search(args));
  }

  /** `ts_rank(vector, query)`: how well the document matches, for `orderBy`. */
  tsRank<S extends string, P, S2 extends string = never, P2 = {}>(vector: Expression<TsVector, S, P>, query: Expression<TsQuery, S2, P2>): Func<number, S | S2, P & P2> {
    return new Func("ts_rank", [vector, query]);
  }

  /**
   * `CASE WHEN cond THEN value ... ELSE default END`: the value of the first true
   * condition, else `default` (`null` when not given).
   *
   * ```ts
   * func.case([Post.views.gt(100), "hot"], [Post.views.gt(10), "warm"], { default: "cold" })
   * func.sum(func.case([Post.published, 1], { default: 0 }))
   * ```
   */
  case<const B extends readonly CaseBranch[]>(...branches: B & CaseChecked<B>): CaseOf<B[number], CaseValue<B[number][1]> | null, CaseScope<B[number]>, CaseParams<B[number]>>;
  case<const A extends readonly [...CaseBranch[], CaseDefault]>(
    ...args: A & CaseChecked<A>
  ): CaseOf<
    Extract<A[number], CaseBranch>,
    CaseValue<Extract<A[number], CaseBranch>[1]> | CaseValue<Extract<A[number], CaseDefault>["default"]>,
    CaseScope<Extract<A[number], CaseBranch>> | ScopeOfNode<Extract<A[number], CaseDefault>["default"]>,
    CaseParams<Extract<A[number], CaseBranch>> & ParamsOfNode<Extract<A[number], CaseDefault>["default"]>
  >;
  case(...args: unknown[]): Case<unknown, string, unknown> {
    const last = args[args.length - 1];
    if (last !== undefined && !Array.isArray(last) && !(last instanceof Node) && typeof last === "object" && last !== null) {
      return new Case(args.slice(0, -1), (last as { default?: unknown }).default);
    }
    return new Case(args, undefined);
  }

  // Window functions: only valid with .over(...).

  /** 1, 2, 3, ... in the window's order. */
  rowNumber(): WindowFunc<bigint> {
    return new WindowFunc("row_number");
  }

  /** Rank with gaps: ties share a rank, the next rank skips (1, 1, 3). */
  rank(): WindowFunc<bigint> {
    return new WindowFunc("rank");
  }

  /** Rank without gaps (1, 1, 2). */
  denseRank(): WindowFunc<bigint> {
    return new WindowFunc("dense_rank");
  }

  percentRank(): WindowFunc<number> {
    return new WindowFunc("percent_rank");
  }

  cumeDist(): WindowFunc<number> {
    return new WindowFunc("cume_dist");
  }

  /** The bucket (1..buckets) of the row when the window is split evenly. */
  ntile(buckets: number): WindowFunc<number> {
    return new WindowFunc("ntile", [new Int(buckets)]);
  }

  /** `expr` on the row `offset` rows before this one, `fallback` if none. */
  lag<T, S extends string, P>(expr: AnyExpr<T, S, P>, offset = 1, fallback?: In<NonNullable<T>>): WindowFunc<T | null, S, P> {
    return new WindowFunc("lag", fallback === undefined ? [expr, new Int(offset)] : [expr, new Int(offset), wrap(fallback)]);
  }

  /** `expr` on the row `offset` rows after this one, `fallback` if none. */
  lead<T, S extends string, P>(expr: AnyExpr<T, S, P>, offset = 1, fallback?: In<NonNullable<T>>): WindowFunc<T | null, S, P> {
    return new WindowFunc("lead", fallback === undefined ? [expr, new Int(offset)] : [expr, new Int(offset), wrap(fallback)]);
  }

  firstValue<T, S extends string, P>(expr: AnyExpr<T, S, P>): WindowFunc<T, S, P> {
    return new WindowFunc("first_value", [expr]);
  }

  lastValue<T, S extends string, P>(expr: AnyExpr<T, S, P>): WindowFunc<T, S, P> {
    return new WindowFunc("last_value", [expr]);
  }

  nthValue<T, S extends string, P>(expr: AnyExpr<T, S, P>, n: number): WindowFunc<T | null, S, P> {
    return new WindowFunc("nth_value", [expr, new Int(n)]);
  }
}

export const func = new Functions();

// -- alias() ----------------------------------------------------------------------------------

/** An `alias()` token: the identity of one other related row. */
export class Alias {}

const aliasIds = new WeakMap<Alias, number>();
let aliasCount = 0;
function aliasId(a: Alias): number {
  let n = aliasIds.get(a);
  if (n === undefined) aliasIds.set(a, (n = ++aliasCount));
  return n;
}

/** Where an `alias()` has no meaning. */
export const ALIAS_PLACES = "alias() marks another related row in a filter condition; it works only in filter() and exclude()";

/** Throws when `item` (a column or a relation path) carries an `alias()` tag. */
export function noAlias(item: unknown): void {
  const alias = item instanceof Column ? item.alias : (item as { [PATH]?: PathState } | null)?.[PATH]?.alias;
  if (alias?.some((a) => a !== undefined)) throw new QueryError(`${String(item)}: ${ALIAS_PLACES}`);
}

// -- relation paths ---------------------------------------------------------------------------

/**
 * `User.posts`: a relation reached from a root model. Its properties continue the path:
 * columns of the related model are {@link Column}s, its relations longer paths (the
 * generated `PostPath` types list them). Used in filters, `load()` and
 * `func.count(User.posts)`; `.objects` gives the relation query set.
 */
/** Where a relation path keeps its state (a symbol: path objects' string keys are the
 * related model's columns and relations). */
export const PATH: unique symbol = Symbol("monorm.path");

/** The null rule of a relation path: `Post.author.orNull()` / `andNotNull()`. */
export type NullRule = "orNull" | "andNotNull";

export interface PathState {
  readonly root: Source;
  /** IR relation names from the root. */
  readonly path: readonly string[];
  /** TypeScript relation names from the root. */
  readonly names: readonly string[];
  readonly target: string;
  /** A path that ends in a `belongsTo` relation: its foreign key columns, and how to read
   * the referenced key of a target instance (one value per column). */
  readonly belongsTo?: { readonly key: readonly Column<unknown, string>[]; readonly read: (o: object) => unknown[] };
  /** Whether the last hop is to-one (`belongsTo` / `hasOne`), counted from the last to-many hop; a root has none. */
  readonly toOne?: boolean;
  /** The null rule of the path. */
  readonly rule?: NullRule;
  /** The `alias()` tag of each hop (`undefined`: untagged); shorter than `path` when the last hops have none. */
  readonly alias?: readonly (Alias | undefined)[];
}

export class RelationPath<M extends ModelSpec, S extends string, H extends readonly Hop[]> {
  /** @internal Phantom: the target model, the root's scope and the hops. */
  declare readonly "~path"?: [M, S, H];
  /** @internal */
  declare readonly [PATH]: PathState;

  /**
   * `Post.author.eq(alice)` is `Post.authorId.eq(alice.id)`: it compares the foreign key
   * column, so the related table is not joined. `.eq(null)` is `IS NULL`. Only a
   * `belongsTo` relation compares with an instance.
   */
  eq(this: RelationPath<M, S, ToOne>, value: M["row"] | null): Condition<S, {}> {
    return compareRelation(this, value, false);
  }

  /** `Post.author.ne(alice)` is `Post.authorId.ne(alice.id)`; `.ne(null)` is `IS NOT NULL`. */
  ne(this: RelationPath<M, S, ToOne>, value: M["row"] | null): Condition<S, {}> {
    return compareRelation(this, value, true);
  }

  /**
   * Another related row: every condition on one to-many path is about one related row for
   * the whole query, and `alias()` names a different one. Keep the result in a variable to
   * use one alias in several conditions:
   *
   * ```ts
   * const p = User.posts.alias();
   * User.objects.filter(User.posts.views.gt(10), p.views.lt(3));   // a popular post and another, unpopular post
   * User.objects.filter(p.title.eq("a"), p.views.lt(3));           // one post: both hold for it
   * ```
   *
   * It tags the last hop only: `User.posts.alias().comments` is another post,
   * `User.posts.comments.alias()` is another comment of the same post. It works in filter
   * conditions, not in aggregates, `orderBy()`, `load()` or `outer()`.
   */
  alias(): this {
    const s = this[PATH];
    if (!s.path.length) throw new TypeError(`alias() applies to a relation such as ${s.root.name}.<relation>, got ${String(this)}`);
    const kept = Array.from({ length: s.path.length - 1 }, (_, i) => s.alias?.[i]);
    const copy = Object.create(Object.getPrototypeOf(this) as object) as this;
    (copy as Record<PropertyKey, unknown>)[PATH] = { ...s, alias: [...kept, new Alias()] };
    return copy;
  }

  /**
   * The null rule of this path: `orNull()` lets the missing related row, and a NULL in any
   * nullable column reached through the path, pass. A method on one comparison wins:
   * `Post.author.orNull().email.ne("x")` keeps the posts without an author.
   */
  orNull(): this {
    return withRule(this, "orNull");
  }

  /** The null rule of this path: `andNotNull()` drops the missing related row, and a NULL in
   * any nullable column reached through the path. A method on one comparison wins. */
  andNotNull(): this {
    return withRule(this, "andNotNull");
  }

  toString(): string {
    const s = this[PATH];
    return [s.root.name, ...s.names].join(".");
  }
}

function withRule<P extends object>(path: P, rule: NullRule): P {
  const copy = Object.create(Object.getPrototypeOf(path)) as P;
  (copy as Record<PropertyKey, unknown>)[PATH] = { ...(path as unknown as { [PATH]: PathState })[PATH], rule };
  return copy;
}

/** Hops that end in a to-one relation. */
type ToOne = readonly [...Hop[], Hop<string, "one" | "opt">];

function compareRelation(path: RelationPath<ModelSpec, string, readonly Hop[]>, value: unknown, neg: boolean): Condition<any, any> {
  const s = path[PATH];
  if (!s.belongsTo) {
    throw new TypeError(`${String(path)} is not a belongsTo relation; only a belongsTo relation compares with an instance (compare a key column instead)`);
  }
  const columns = s.belongsTo.key.map((c) => c.withRule(s.rule));
  if (value === null) {
    const nulls = columns.map((c) => new IsNull(c, neg));
    return nulls.length === 1 ? nulls[0]! : neg ? or(...nulls) : and(...nulls);
  }
  const key = s.belongsTo.read(value as object);
  const missing = key.find((k) => k === null || k === undefined);
  if (key.length !== columns.length || missing !== undefined) {
    throw new TypeError(`${String(path)} can't compare with an instance whose key is ${String(missing)}`);
  }
  let different: Condition<any, any>;
  if (columns.length === 1) {
    if (!neg) return new PathComparison("eq", columns[0]!, wrap(key[0]));
    different = new Comparison("ne", columns[0]!, wrap(key[0]));
  } else {
    const match = columns.map((c, i) => new Comparison("eq", c, wrap(key[i])));
    if (!neg) return new PathMatch(match);
    different = new Negated(new Together(match));
  }
  // `path.ne(x)` is `not(path.eq(x))`: a NULL key stays, unless the path has its own null rule.
  const nullable = columns.filter((c) => c.canBeNull());
  if (s.rule !== undefined || !nullable.length) return different;
  return new NullKept(different, nullable.map((c) => new IsNull(c, false)));
}

/** Where NULLs go in an ordering. */
export interface OrderOptions {
  readonly nulls?: "first" | "last" | undefined;
}

export class Ordering<S extends string = never, P = {}> {
  /** @internal */
  declare readonly "~types"?: [S, P];

  constructor(
    readonly expr: Node,
    readonly descending: boolean,
    readonly nulls?: "first" | "last",
  ) {
    if (nulls !== undefined && nulls !== "first" && nulls !== "last") {
      throw new TypeError(`nulls is "first" or "last", not ${JSON.stringify(nulls)}`);
    }
  }

  /** The opposite order, NULLs included. */
  reversed(): Ordering<S, P> {
    return new Ordering(this.expr, !this.descending, this.nulls === undefined ? undefined : this.nulls === "first" ? "last" : "first");
  }

  /** @internal */
  ir(ctx: IRContext): IR {
    const ir: IR = { expr: this.expr.ir(ctx), desc: this.descending };
    if (this.nulls !== undefined) ir["nulls"] = this.nulls;
    return ir;
  }
}

// -- conditions ---------------------------------------------------------------------------------

class Comparison extends Condition<any, any> {
  constructor(
    readonly op: string,
    readonly left: Node,
    readonly right: Node,
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    return { t: "cmp", op: this.op, l: this.left.ir(ctx), r: this.right.ir(ctx) };
  }

  override nullValues(method: string): Node[] {
    return eitherSide(method, this, tested(this));
  }
}

class Arith extends Expression<any, any, any> {
  constructor(
    readonly op: string,
    readonly left: Node,
    readonly right: Node,
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    return { t: "arith", op: this.op, l: this.left.ir(ctx), r: this.right.ir(ctx) };
  }
}

class InSelect extends Condition<any, any> {
  constructor(
    readonly item: Node,
    readonly query: Subquery,
    readonly neg: boolean,
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    return { t: "in_select", item: this.item.ir(ctx), select: this.query.subqueryIr(ctx, "in()"), neg: this.neg };
  }

  override nullValues(method: string): Node[] {
    return nullableValues(method, [this.item]);
  }
}

class InList extends Condition<any, any> {
  constructor(
    readonly item: Node,
    readonly values: Node[],
    readonly neg: boolean,
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    return { t: "in", item: this.item.ir(ctx), values: this.values.map((v) => v.ir(ctx)), neg: this.neg };
  }

  override nullValues(method: string): Node[] {
    return nullableValues(method, [this.item]);
  }
}

/** `IN (param)` / `NOT IN (param)`: the param is a whole list of any length. */
class InParam extends Condition<any, any> {
  constructor(
    readonly item: Node,
    readonly values: ParamRef<string>,
    readonly neg: boolean,
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    const slot = this.values.slot(ctx.params);
    return { t: "in_param", item: this.item.ir(ctx), i: slot["i"], neg: this.neg };
  }

  override nullValues(method: string): Node[] {
    return nullableValues(method, [this.item]);
  }
}

class IsNull extends Condition<any, any> {
  constructor(
    readonly item: Node,
    readonly neg: boolean,
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    return { t: "is_null", item: this.item.ir(ctx), neg: this.neg };
  }

  override nullValues(method: string): Node[] {
    throw new TypeError(`${method}() does not apply to ${describe(this)}: it is already a NULL test`);
  }
}

class Like extends Condition<any, any> {
  constructor(
    readonly item: Node,
    readonly pattern: string | Bound | ParamRef<string>,
    readonly ci: boolean,
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    const p = this.pattern;
    const pattern = p instanceof Node ? p.ir(ctx) : p instanceof ParamRef ? p.slot(ctx.params) : ctx.param(p);
    return { t: "like", item: this.item.ir(ctx), pattern, ci: this.ci, neg: false };
  }

  override nullValues(method: string): Node[] {
    return nullableValues(method, [this.item]);
  }
}

/** A constant condition. `in([])` and `notIn([])` keep the `column` they test, so `orNull()` and
 * `andNotNull()` apply to them as to any other `in`. */
class Const extends Condition<never, {}> {
  constructor(
    readonly value: boolean,
    readonly column: Node | undefined = undefined,
  ) {
    super();
  }

  ir(): IR {
    return { t: "const", value: this.value };
  }

  override nullValues(method: string): Node[] {
    if (this.column === undefined) return super.nullValues(method);
    return nullableValues(method, [this.column]);
  }
}

class BoolOp extends Condition<any, any> {
  constructor(
    readonly op: "and" | "or",
    readonly items: Node[],
  ) {
    super();
  }

  ir(ctx: IRContext): IR {
    return { t: this.op, items: this.items.map((i) => i.ir(ctx)) };
  }
}

/** An AND that is one comparison: `between` and a composite key match. `orNull()` adds one
 * `IS NULL` per nullable column it compares. */
class Together extends BoolOp {
  constructor(items: Condition<any, any>[]) {
    super("and", items);
  }

  override nullValues(method: string): Node[] {
    if (!this.items.every((item) => item instanceof Comparison)) return super.nullValues(method);
    return eitherSide(method, this, tested(this));
  }
}

class Not extends Condition<any, any> {
  constructor(readonly item: Node) {
    super();
  }

  ir(ctx: IRContext): IR {
    return { t: "not", item: this.item.ir(ctx) };
  }
}

/** The `ne` of a composite key: one comparison, so `orNull()` applies to it. */
class Negated extends Not {
  constructor(override readonly item: Condition<any, any>) {
    super(item);
  }

  override nullValues(method: string): Node[] {
    return this.item.nullValues(method);
  }
}

/** `path.eq(x)` of a single key: it keeps the rows with a NULL key under `not()`. */
class PathComparison extends Comparison {}

/** `path.eq(x)` of a composite key: it keeps the rows with a NULL key under `not()`. */
class PathMatch extends Together {}

/** `path.ne(x)` of a nullable key: `(key <> x OR key IS NULL)`, the form of `not(path.eq(x))`.
 * `orNull()` is already there; `andNotNull()` drops the NULL keys again. */
class NullKept extends BoolOp {
  constructor(
    readonly base: Condition<any, any>,
    nulls: Condition<any, any>[],
  ) {
    super("or", [base, ...nulls]);
  }

  override orNull(): Condition<any, any> {
    return this;
  }

  override andNotNull(): Condition<any, any> {
    return this.base.andNotNull();
  }
}

/** A condition from a boolean expression (`Post.published` as `published = TRUE`). */
export function asCondition(value: unknown): Node {
  if (value instanceof Condition) {
    return value;
  }
  if (value instanceof Expression) {
    return new Comparison("eq", value, new Literal(true));
  }
  throw new TypeError(`expected a condition such as User.email.eq("a@b.c"), got ${String(value)}`);
}

type CondArgs = readonly Expression<boolean | null, string, unknown>[];
type ScopeOf<C extends CondArgs> = C[number] extends Expression<unknown, infer S, unknown> ? S : never;
/** The intersection of the params of several expressions. */
export type ParamsOf<C extends readonly unknown[]> = UnionToIntersection<
  { [K in keyof C]: C[K] extends Expression<unknown, string, infer P> ? P : {} }[number]
>;
type UnionToIntersection<U> = (U extends unknown ? (x: U) => void : never) extends (x: infer I) => void ? I : never;

function combine(op: "and" | "or", items: readonly unknown[]): Node {
  const flat: Node[] = [];
  for (const item of items.map(asCondition)) {
    if (item instanceof BoolOp && item.op === op) {
      flat.push(...item.items);
    } else {
      flat.push(item);
    }
  }
  return flat.length === 1 ? flat[0]! : new BoolOp(op, flat);
}

/** All of `conditions`; `and()` is true. */
export function and<const C extends CondArgs>(...conditions: C): Condition<ScopeOf<C>, ParamsOf<C>> {
  return (conditions.length ? combine("and", conditions) : new Const(true)) as never;
}

/** Any of `conditions`; `or()` is false. */
export function or<const C extends CondArgs>(...conditions: C): Condition<ScopeOf<C>, ParamsOf<C>> {
  return (conditions.length ? combine("or", conditions) : new Const(false)) as never;
}

export function not<S extends string, P>(condition: Expression<boolean | null, S, P>): Condition<S, P> {
  return new Not(resolveNullRule(asCondition(condition), true)) as never;
}

/** The value of a condition that is a constant (`and()`, `not(or())`, `notIn([])`), else `undefined`. */
export function constantTruth(condition: unknown): boolean | undefined {
  if (condition instanceof Const) return condition.value;
  if (condition instanceof Not) {
    const inner = constantTruth(condition.item);
    return inner === undefined ? undefined : !inner;
  }
  if (condition instanceof BoolOp) {
    const values = condition.items.map(constantTruth);
    const decisive = condition.op === "or";
    if (values.includes(decisive)) return decisive;
    if (!values.includes(undefined)) return !decisive;
  }
  return undefined;
}

const ARITH: Record<string, string> = { add: "+", sub: "-", mul: "*", div: "/", mod: "%", concat: "||" };
const SYMBOLS: Record<string, string> = { eq: "==", ne: "!=", lt: "<", le: "<=", gt: ">", ge: ">=" };

/** A condition or value as text, for error messages. */
function describe(node: unknown): string {
  if (typeof node === "string") return JSON.stringify(node);
  if (node instanceof Column) return node.text;
  if (node instanceof Literal) return typeof node.value === "string" ? JSON.stringify(node.value) : String(node.value);
  if (node instanceof Comparison) return `(${describe(node.left)} ${SYMBOLS[node.op] ?? node.op} ${describe(node.right)})`;
  if (node instanceof InList) return `${describe(node.item)} ${node.neg ? "NOT IN" : "IN"} (${node.values.map(describe).join(", ")})`;
  if (node instanceof InSelect) return `${describe(node.item)} ${node.neg ? "NOT IN" : "IN"} (subquery)`;
  if (node instanceof Like) return `${describe(node.item)} ${node.ci ? "ILIKE" : "LIKE"} ${describe(node.pattern)}`;
  if (node instanceof IsNull) return `${describe(node.item)} IS ${node.neg ? "NOT " : ""}NULL`;
  if (node instanceof Const) return node.value ? "TRUE" : "FALSE";
  if (node instanceof Negated) {
    const pairs = (node.item as BoolOp).items.filter((i): i is Comparison => i instanceof Comparison);
    return `(${pairs.map((i) => describe(i.left)).join(", ")}) != (${pairs.map((i) => describe(i.right)).join(", ")})`;
  }
  if (node instanceof Not) return `not(${describe(node.item)})`;
  if (node instanceof BoolOp) return `(${node.items.map(describe).join(node.op === "and" ? " AND " : " OR ")})`;
  if (node instanceof Func) return `${node.name}(${node.args.map(describe).join(", ")})`;
  if (node instanceof Arith) return `(${describe(node.left)} ${ARITH[node.op] ?? node.op} ${describe(node.right)})`;
  if (node instanceof Bound) return describe(node.param);
  if (node instanceof Int) return String(node.value);
  if (node instanceof ScalarSubquery) return "(subquery).asScalar()";
  if (node instanceof Case) {
    const whens = node.whens.map(([c, v]) => `[${describe(c)}, ${describe(v)}]`).join(", ");
    return `case(${whens}${node.fallback === undefined ? "" : `, default=${describe(node.fallback)}`})`;
  }
  if (node instanceof Window) return `${describe(node.func)}.over(...)`;
  if (node instanceof Labeled) return `${describe(node.expr)}.label(${JSON.stringify(node.name)})`;
  if (node instanceof JsonPath) return `${describe(node.item)}${node.path.map((k) => `[${JSON.stringify(k)}]`).join("")}${node.text ? ".asText()" : ""}`;
  if (node instanceof Outer) return `outer(${describe(node.column)})`;
  if (node instanceof Excluded) return `excluded(${describe(node.column)})`;
  return String(node);
}

/** The operands a comparison tests, whatever their kind; empty for any other condition. */
function tested(leaf: Node): Node[] {
  if (leaf instanceof Comparison) return [leaf.left, leaf.right];
  if (leaf instanceof InList || leaf instanceof InSelect || leaf instanceof Like) return [leaf.item];
  if (leaf instanceof Together) return leaf.items.flatMap(tested);
  if (leaf instanceof Negated) return tested(leaf.item);
  return [];
}

function isNegative(leaf: Node): boolean {
  if (leaf instanceof Comparison) return leaf.op === "ne";
  return leaf instanceof Negated || ((leaf instanceof InList || leaf instanceof InSelect) && leaf.neg);
}

/** The values a comparison tests that satisfy `keep`. */
function strictValues(leaf: Node, keep: (node: Node) => boolean): Node[] {
  return tested(leaf).filter(keep);
}

/** A nullable column. A NOT NULL column behind a to-one path is not a nullable value: a negation
 * keeps the rows with no related row. */
function isNullableColumn(node: Node): node is Column<unknown, string> {
  return node instanceof Column && node.canBeNull();
}

const nodeIds = new WeakMap<object, number>();
let nodeCount = 0;

function identity(node: object): number {
  let id = nodeIds.get(node);
  if (id === undefined) nodeIds.set(node, (id = ++nodeCount));
  return id;
}

/** `tag(part,...)`, or `undefined` when a part has no key. Every part is a string, a number, a
 * `tag(...)` or a quoted string, so two different parts never give one key. */
function keyOf(tag: string, ...parts: (string | undefined)[]): string | undefined {
  return parts.includes(undefined) ? undefined : `${tag}(${parts.join(",")})`;
}

/** The key of a literal value, or `undefined` for a value with no exact text (bytes, an object). */
function literalKey(value: unknown): string | undefined {
  if (value === null) return "null";
  switch (typeof value) {
    case "string":
      return JSON.stringify(value);
    case "boolean":
      return String(value);
    case "number":
      return Object.is(value, -0) ? "-0" : String(value);
    case "bigint":
      return `${value}n`;
  }
  if (value instanceof Date) return `date(${value.getTime()})`;
  if (value instanceof Decimal) return `decimal(${JSON.stringify(value.toString())})`;
  if (value instanceof Duration) return `duration(${value.micros}n)`;
  if (Array.isArray(value)) return keyOf("list", ...value.map((v) => literalKey(v)));
  return undefined;
}

function orderKey(o: Ordering<string, unknown>): string | undefined {
  return keyOf("order", valueKey(o.expr), String(o.descending), JSON.stringify(o.nulls ?? null));
}

/**
 * The key of a value or a condition: every part that gives its SQL, and nothing else. Two nodes
 * with one key are one value. `undefined` for a node that the function does not know and for a
 * subquery or a window, which it does not compare.
 */
function valueKey(node: unknown): string | undefined {
  if (typeof node === "string") return JSON.stringify(node);
  if (node instanceof Column) return keyOf("col", JSON.stringify(node.key));
  if (node instanceof Literal) return keyOf("lit", literalKey(node.value));
  if (node instanceof Bound) return node.transform === undefined ? valueKey(node.param) : undefined;
  if (node instanceof ParamRef) return keyOf("param", JSON.stringify(node.name));
  if (node instanceof Int) return keyOf("int", String(node.value));
  if (node instanceof Config) return keyOf("config", JSON.stringify(node.value));
  if (node instanceof Excluded) return keyOf("excluded", valueKey(node.column));
  if (node instanceof Outer) return keyOf("outer", valueKey(node.column));
  if (node instanceof Labeled) return keyOf("label", valueKey(node.expr), JSON.stringify(node.name));
  if (node instanceof Arith) return keyOf("arith", JSON.stringify(node.op), valueKey(node.left), valueKey(node.right));
  if (node instanceof JsonPath) {
    return keyOf("json", valueKey(node.item), JSON.stringify(node.path), String(node.text));
  }
  if (node instanceof Case) {
    const whens = node.whens.map(([c, v]) => keyOf("when", valueKey(c), valueKey(v)));
    return keyOf("case", keyOf("whens", ...whens), node.fallback === undefined ? "none" : valueKey(node.fallback));
  }
  if (node instanceof Func) {
    const rel = node.rel === undefined ? "none" : keyOf("rel", String(identity(node.rel[PATH].root)), JSON.stringify(node.rel[PATH].path));
    return keyOf(
      "func",
      JSON.stringify(node.name),
      keyOf("args", ...node.args.map((a) => valueKey(a))),
      String(node.distinct),
      node.filter === undefined ? "none" : valueKey(node.filter),
      keyOf("orders", ...node.order.map((o) => orderKey(o))),
      rel,
    );
  }
  if (node instanceof Comparison) return keyOf("cmp", JSON.stringify(node.op), valueKey(node.left), valueKey(node.right));
  if (node instanceof InList) return keyOf("in", String(node.neg), valueKey(node.item), keyOf("values", ...node.values.map((v) => valueKey(v))));
  if (node instanceof Like) return keyOf("like", String(node.ci), valueKey(node.item), valueKey(node.pattern));
  if (node instanceof IsNull) return keyOf("isnull", String(node.neg), valueKey(node.item));
  if (node instanceof Const) return keyOf("const", String(node.value));
  if (node instanceof BoolOp) return keyOf(node.op, ...node.items.map((i) => valueKey(i)));
  if (node instanceof Not) return keyOf("not", valueKey(node.item));
  return undefined;
}

/** The name of a value for the null rule: a column by its path and its `alias()` tags, any other
 * value by its {@link valueKey}, so two separate `func.lower(x)` nodes are one value. A node that
 * `valueKey` cannot name keeps its identity: two such nodes are two values. */
function colKey(node: Node): string {
  return valueKey(node) ?? `@${identity(node)}`;
}

/** The columns that `items` test for NULL the way the two null methods build it: `col IS NOT NULL`
 * in an `and()`, `col IS NULL` (or `not(col IS NOT NULL)`) in an `or()`. */
function nullSiblings(items: readonly Node[], testsNotNull: boolean): string[] {
  const out: string[] = [];
  for (const i of items) {
    if (i instanceof IsNull && i.neg === testsNotNull) out.push(colKey(i.item));
    else if (i instanceof Not && i.item instanceof IsNull && i.item.neg !== testsNotNull) out.push(colKey(i.item.item));
  }
  return out;
}

/**
 * Applies the null rule to `condition` and returns the condition to run.
 *
 * A comparison on a nullable column that has neither `orNull()` nor `andNotNull()` and either sits
 * under `not()` or is a `ne` / `notIn` throws. A comparison is handled when a sibling `IS NULL` in
 * an enclosing `or()`, or a sibling `IS NOT NULL` in an enclosing `and()`, is on its column: the
 * shape the two methods build, which stays correct under `not()`.
 *
 * A column that comes from a path with a null rule (`Post.author.orNull()`) gets the method of the
 * path, unless its comparison is handled. A `path.eq(x)` of a nullable key under `not()` keeps the
 * rows with a NULL key.
 *
 * With `strict` false (a `case()` condition, a `select()` value) the path rule applies and the
 * two throws are skipped: the condition is a value there, not a filter.
 */
export function resolveNullRule(condition: Node, negated = false, strict = true): Node {
  const ruleOf = (leaf: Node, neg: boolean, handled: ReadonlySet<string>): Node => {
    // The rule of a ruled column inside a computed value applies to the whole value.
    const ruled = new Map<string, [Node, NullRule]>();
    for (const value of tested(leaf)) {
      if (handled.has(colKey(value))) continue;
      for (const c of leafColumns(value)) if (c.rule) ruled.set(`${colKey(value)}|${c.rule}`, [value, c.rule]);
    }
    let out = leaf;
    for (const [value, rule] of ruled.values()) {
      const keepsNull = rule === "orNull";
      const tests = nullTests([value], keepsNull);
      if (tests.length) out = keepsNull ? or(out as Condition, ...tests) : and(out as Condition, ...tests);
    }
    if (out !== leaf) return out;
    if (neg && (leaf instanceof PathComparison || leaf instanceof PathMatch)) {
      const keys = strictValues(leaf, isNullableColumn).filter((c) => !handled.has(colKey(c)));
      if (keys.length) return and(leaf, ...keys.map((c) => new IsNull(c, true)));
    }
    return leaf;
  };
  const walk = (node: Node, neg: boolean, handled: ReadonlySet<string>): Node => {
    if (node instanceof Not && !(node instanceof Negated)) {
      const item = walk(node.item, true, handled);
      return item === node.item ? node : new Not(item);
    }
    if (node instanceof BoolOp && !(node instanceof PathMatch)) {
      const inner = new Set([...handled, ...nullSiblings(node.items, node.op === "and")]);
      const items = node.items.map((i) => walk(i, neg, inner));
      if (items.every((i, n) => i === node.items[n])) return node;
      return node instanceof Together ? new Together(items as Condition<any, any>[]) : new BoolOp(node.op, items);
    }
    const ruled = ruleOf(node, neg, handled);
    if (ruled !== node) return ruled;
    for (const col of strict ? strictValues(node, isStrictValue) : []) {
      if (handled.has(colKey(col))) continue;
      if (neg) {
        throw new QueryError(
          `${describe(node)} sits under not() / exclude() and ${describe(col)} is nullable: add orNull() or andNotNull() to the comparison. ` +
            "orNull() drops NULL rows under negation, andNotNull() keeps them",
        );
      }
      if (isNegative(node)) {
        throw new QueryError(
          `${describe(node)} on the nullable ${describe(col)} drops NULL rows silently: add orNull() or andNotNull() to the comparison. ` +
            "orNull() keeps NULL rows, andNotNull() drops them",
        );
      }
    }
    return node;
  };
  return walk(condition, negated, new Set());
}

/**
 * @internal `column` differs from `value`, or from every item of an array; a NULL row of a
 * nullable column counts as different, except from `null`.
 */
export function differs(column: Column<unknown, string>, value: unknown): Condition<string, {}> {
  const condition = (Array.isArray(value) ? column.notIn(value as never) : column.ne(value as never)) as Condition<string, {}>;
  return column.canBeNull() && !(condition instanceof IsNull) ? (condition.orNull() as Condition<string, {}>) : condition;
}

/** `Decimal` instances are values, not expressions; re-exported for `instanceof`. */
export { Decimal };
