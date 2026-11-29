/**
 * TypeScript ORM with a Rust core: the same schema, engine and query semantics as the
 * Python package.
 *
 * Models come from a schema file (`schema.prisma`) through a generated module
 * (`monorm generate typescript`), which types everything:
 *
 * ```ts
 * import { connect } from "monorm";
 * import { User } from "./models.js";
 *
 * await connect("postgres://...");
 * const users = await User.objects.filter(User.posts.createdAt.lt(yesterday));
 * ```
 */

export { Decimal } from "./decimal.js";
export { Duration, type DurationParts } from "./duration.js";
export type { JsonValue, In, DeleteArgs, ModelSpec, Hop, HopKind, ColType, FieldMeta, RelationMeta } from "./meta.js";
export { camel } from "./meta.js";
export {
  Column,
  Condition,
  Expression,
  Case,
  JsonPath,
  type TsQuery,
  type TsVector,
  Func,
  Ordering,
  ParamRef,
  RelationPath,
  ScalarSubquery,
  Window,
  WindowDef,
  WindowFunc,
  and,
  excluded,
  exists,
  func,
  not,
  or,
  outer,
  param,
  window,
} from "./expr.js";
export type { AggregateOptions, CaseDefault, Many, Compat, Operand, OrderOptions, RowOf, RowsRef } from "./expr.js";
export { type AppInfo, IndexRef, type LoadOptions, ModelMeta, Registry, column, define, describe, load, loads, registry } from "./model.js";
export type { FieldInfo, ModelInfo, RelationInfo } from "./model.js";
export type { Instance, ModelClass, Row, SchemaIR } from "./model.js";
export { BoundQuerySet, of } from "./bound.js";
export { InspectedStatement, InsertMany, InsertOne, ManyRelatedSet, OneRowQuery, Prepared, PreparedOneRowQuery, QuerySet, RelatedSet, UpsertOne, WriteStatement, useModelMethods, useQuerySet } from "./query.js";
export type { Page, PageOptions } from "./pagination.js";
export type { PreparedWrite as PreparedWriteStatement, WriteShape } from "./prepared-write.js";
export type { AddOptions, BatchOptions, CopyOptions, FieldOrder, LoadAll, LoadItem, LoadOf, LockOptions, OnConflictOptions, PreparedInsert, PreparedUpdate, QueriesOf, QuerySetOf, Simplify, Via } from "./query.js";
export { Select } from "./select.js";
export { CompoundSelect } from "./compound.js";
export { Cte, CteColumn } from "./cte.js";
export type { CteSelf } from "./cte.js";
export { Database, connect, getDatabase, scope, skipTriggers, unscoped } from "./db.js";
export type { ConnectOptions, Isolation, QueryEvent, SessionLockOptions, TransactionOptions } from "./db.js";
export {
  DatabaseError,
  DecodeError,
  DoesNotExist,
  IntegrityError,
  LockNotAvailable,
  MultipleObjectsReturned,
  NotConnected,
  NotLoaded,
  ORMError,
  QueryError,
  ReadOnlyModel,
  SchemaError,
  TransactionAborted,
  TransactionRequired,
  TransactionTimeoutError,
  UnfilteredWriteError,
  ValidationError,
  VersionConflict,
  ScopeMismatch,
  ScopeMissing,
  WriteProtected,
} from "./errors.js";
export { AdapterWriteError, FieldAdapterError, Pending, PreparedWrite, registerFieldAdapter } from "./adapters.js";
export type { FieldAdapter } from "./adapters.js";
export { allowWrites } from "./protection.js";
export * as debug from "./debug.js";
export { Migration, MigrationError, Migrations, Migrator, Pulled, pull } from "./migrations.js";
export type { Drift, Plan, PlanOperation, Status, Step, SchemaSource } from "./migrations.js";

export type { QueryInspection, StatementInspection } from "./inspection.js";
export { statementInspection } from "./inspection.js";
