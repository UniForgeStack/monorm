/** Rows and assignments for INSERT / UPDATE statements. */

import { adaptValues } from "./adapters.js";
import { Expression, IRContext, ParamRef, wrap, type IR } from "./expr.js";
import { fieldValue, type ModelMeta } from "./model.js";
import { flattenGroup, jsonInsert, NestedValue, nestedAssignments } from "./nested.js";

/** Values of one row by TypeScript name, a to-one relation (`author: user`) giving its
 * key column. Expressions are refused unless `expressions`. */
function normalize(meta: ModelMeta, row: object, what: string, expressions: boolean): Map<string, unknown> {
  const values = new Map<string, unknown>();
  const many = what === "updateMany";
  for (const [key, value] of Object.entries(row)) {
    if (value === undefined) {
      continue;
    }
    if (value instanceof ParamRef && (!expressions || many)) {
      throw new TypeError(`${meta.name}.${key}: param() is a placeholder of a prepared write; call .prepare()`);
    }
    if (!expressions && value instanceof Expression) {
      throw new TypeError(`${meta.name}.${key}: ${what} takes plain values, not expressions`);
    }
    const cell = many && value instanceof Expression;
    // The engine refuses a generated column, so a write that names one goes on to it.
    const f = meta.generated.has(key) ? meta.fields.get(key) : meta.inputFields.get(key);
    if (f) {
      if (f.nested !== undefined && what === "getOrInsert") {
        throw new TypeError(`getOrInsert: ${meta.name}.${key} is a nested field; look up by a plain field of a unique constraint`);
      }
      if (cell && f.nested !== undefined) {
        throw new TypeError(`${meta.name}.${key}: updateMany takes plain values for a nested field, not expressions`);
      }
      if (f.nested !== undefined && many && value !== null && !(value instanceof NestedValue)) {
        throw new TypeError(`updateMany: ${meta.name}.${key} is an object; an object patches, and updateMany only replaces. Pass a ${f.nested.type.name} value, or use update() to patch`);
      }
      if (f.nested === undefined || what === "update") values.set(f.ir, value);
      else if (f.nested.storage === "json") values.set(f.ir, jsonInsert(f.nested, value));
      else for (const [leaf, v] of flattenGroup(f.nested, value)) values.set(leaf, v);
      continue;
    }
    const rel = meta.relations.get(key);
    if (rel?.kind === "belongsTo") {
      if (cell) throw new TypeError(`${meta.name}.${key}: updateMany takes plain values for a relation, not expressions`);
      const target = meta.registry.get(rel.target);
      rel.from.forEach((from, i) => {
        values.set(from, value === null ? null : fieldValue(value as object, target.fieldByIr.get(rel.to[i]!)!.name));
      });
      continue;
    }
    if (rel?.kind === "linkedOne" || rel?.kind === "linkedMany") {
      throw new TypeError(`${meta.name}.${key} is a linked relation: read-only`);
    }
    throw new TypeError(`${meta.name} has no field ${JSON.stringify(key)}`);
  }
  return values;
}

/** Throws for the first input field that `has` does not find and that has no default. */
export function requireFields(meta: ModelMeta, has: (ir: string) => boolean): void {
  for (const f of meta.inputFieldList) {
    const parts = f.nested?.storage === "columns" ? f.nested.leaves.map((l) => meta.fieldByIr.get(l.ir)!) : [f];
    if (parts.some((p) => !has(p.ir) && !(p.hasInsertDefault || p.nullable))) {
      throw new TypeError(`${meta.name}.${f.name} is required`);
    }
  }
}

/**
 * The row of a prepared `insert(values)`: the columns in schema order, and per column a
 * plain value, a `ParamRef` (filled per call) or `undefined` (the column's default).
 */
export function prepareInsertTemplate(meta: ModelMeta, row: object): { fields: string[]; cells: unknown[]; provided: Set<string> } {
  const plain: Record<string, unknown> = {};
  const refs = new Map<string, ParamRef<string>>();
  for (const [key, value] of Object.entries(row)) {
    if (!(value instanceof ParamRef)) {
      plain[key] = value;
      continue;
    }
    const f = meta.generated.has(key) ? meta.fields.get(key) : meta.inputFields.get(key);
    if (!f || f.nested !== undefined) {
      throw new TypeError(`${meta.name}.${key}: param() sets a plain column in a prepared insert`);
    }
    refs.set(f.ir, value);
  }
  const values = normalize(meta, plain, "insert", false);
  for (const ir of refs.keys()) {
    if (values.has(ir)) throw new TypeError(`${meta.name}.${meta.fieldByIr.get(ir)!.name} is given twice`);
  }
  requireFields(meta, (ir) => values.has(ir) || refs.has(ir));
  const fields = meta.fieldList.map((f) => f.ir).filter((n) => values.has(n) || refs.has(n));
  return { fields, cells: fields.map((n) => refs.get(n) ?? values.get(n)), provided: new Set(fields) };
}

/**
 * Validates insert rows and aligns them on one column list: the fields any row sets
 * (IR names, schema order), each row's values in that order (`undefined`: the column's
 * default), and the fields given explicitly (the default `onConflict(..., { update: true })` columns).
 */
export function prepareRows(
  meta: ModelMeta,
  rows: readonly object[],
): { fields: string[]; rows: unknown[][]; provided: Set<string> } {
  const normalized: Map<string, unknown>[] = [];
  const provided = new Set<string>();
  for (const row of rows) {
    const values = normalize(meta, row, "insert", false);
    for (const k of values.keys()) {
      provided.add(k);
    }
    requireFields(meta, (ir) => values.has(ir));
    normalized.push(values);
  }
  const fields = meta.fieldList.map((f) => f.ir).filter((n) => normalized.some((v) => v.has(n)));
  return { fields, rows: normalized.map((v) => fields.map((n) => v.get(n))), provided };
}

/** `getOrInsert`'s lookup by IR field name: plain, non-null values; a to-one relation
 * (`author: user`) gives its key field. */
export function lookupValues(meta: ModelMeta, lookup: object): Map<string, unknown> {
  const values = normalize(meta, lookup, "getOrInsert", false);
  for (const [field, value] of values) {
    if (value === null) {
      throw new TypeError(`getOrInsert: ${meta.name}.${meta.fieldByIr.get(field)!.name} is null; NULL never conflicts, so the row is not unique`);
    }
  }
  if (!values.size) {
    throw new TypeError("getOrInsert() needs the fields of a unique constraint");
  }
  return values;
}

/** The expression cells of `updateMany` rows, as the engine takes them: `shapes` are the distinct lists (one entry per
 * field, an expression's IR or `null`); row `i` has the shape `shapes[shapeOf[i]]` and the literal values `slots[i]`. */
export interface RowExprs {
  readonly shapes: (IR | null)[][];
  readonly shapeOf: number[];
  readonly slots: unknown[][];
}

/**
 * Validates `updateMany` rows: each has the primary key and the same fields, no primary key
 * twice. A cell is a plain value or an expression over the model's own columns; the key is
 * plain. Gives the fields (IR names, the primary key first) and the rows aligned on them. An
 * expression cell holds `null` in its row and its IR in `exprs` (`undefined` when no cell is an expression).
 */
export function prepareUpdateRows(meta: ModelMeta, rows: readonly object[]): { fields: string[]; rows: unknown[][]; exprs?: RowExprs } {
  const pk = meta.key.map((f) => f.ir);
  const label = meta.key.map((f) => f.name).join(", ");
  const normalized: Map<string, unknown>[] = [];
  const seen = new Set<string>();
  let fields: Set<string> | undefined;
  let hasExpr = false;
  rows.forEach((row, n) => {
    const values = normalize(meta, row, "updateMany", true);
    if (pk.some((f) => values.get(f) instanceof Expression)) {
      throw new TypeError("updateMany: the primary key must be a plain value");
    }
    hasExpr ||= [...values.values()].some((v) => v instanceof Expression);
    const id = pk.map((f) => values.get(f));
    if (id.some((v) => v === undefined || v === null)) {
      throw new TypeError(`updateMany row ${n} has no ${label}`);
    }
    const k = id.map((v) => (typeof v === "number" ? BigInt(v) : v)).map((v) => `${typeof v}:${String(v)}`).join("\u0000");
    if (seen.has(k)) {
      throw new TypeError(`updateMany: ${label}=${id.map(String).join(", ")} appears twice`);
    }
    seen.add(k);
    const keys = new Set(values.keys());
    if (fields === undefined) {
      if (keys.size === pk.length) {
        throw new TypeError(`updateMany rows need a field to set besides ${label}`);
      }
      fields = keys;
    } else if (keys.size !== fields.size || [...keys].some((x) => !fields!.has(x))) {
      throw new TypeError(`updateMany rows must set the same fields; row ${n} differs`);
    }
    normalized.push(values);
  });
  if (fields === undefined) {
    return { fields: [], rows: [] };
  }
  const names = [...pk, ...meta.fieldList.map((f) => f.ir).filter((f) => fields!.has(f) && !pk.includes(f))];
  const plain = normalized.map((v) => names.map((f) => (v.get(f) instanceof Expression ? null : v.get(f))));
  if (!hasExpr) return { fields: names, rows: plain };
  const exprs: RowExprs = { shapes: [], shapeOf: [], slots: [] };
  const known = new Map<string, number>();
  for (const v of normalized) {
    const slots: unknown[] = [];
    const ctx = new IRContext(meta, slots);
    const shape = names.map((f) => {
      const cell = v.get(f);
      return cell instanceof Expression ? cell.ir(ctx) : null;
    });
    const text = JSON.stringify(shape);
    let at = known.get(text);
    if (at === undefined) {
      at = exprs.shapes.length;
      known.set(text, at);
      exprs.shapes.push(shape);
    }
    exprs.shapeOf.push(at);
    exprs.slots.push(slots);
  }
  return { fields: names, rows: plain, exprs };
}

/** `SET` items as IR: plain values become parameters, expressions compile in `ctx`. */
export function assignments(meta: ModelMeta, values: object, ctx: IRContext): IR[] {
  return [...normalize(meta, values, "update", true)].flatMap(([field, value]) => {
    const nested = meta.fieldByIr.get(field)?.nested;
    return nested !== undefined ? nestedAssignments(nested, value, ctx) : [{ field, value: wrap(value).ir(ctx) }];
  });
}

/** Validate explicit local-only attachment using definition-prepared inputs. */
export function prepareAttach(meta: ModelMeta, row: object): { fields: string[]; rows: unknown[][] } {
  return prepareAttachMany(meta, [row]);
}

/** `prepareAttach` for several rows: the fields set by any row, a row that leaves one out takes its default. */
export function prepareAttachMany(meta: ModelMeta, rows: readonly object[]): { fields: string[]; rows: unknown[][] } {
  const local = meta.attachInputFields;
  if (local === undefined) throw new TypeError(`${meta.name} is not a child of a multi-table model`);
  const allowed = new Set(local.map((f) => f.ir));
  const normalized = rows.map((row) => {
    const values = normalize(meta, adaptValues(meta, row, "attach"), "attach", false);
    for (const name of values.keys()) {
      if (!allowed.has(name)) throw new TypeError(`${meta.name}.${name}: attach accepts only local child fields`);
    }
    for (const field of local) {
      if (!values.has(field.ir) && !(field.hasServerValue || field.nullable)) throw new TypeError(`${meta.name}.${field.name} is required`);
    }
    return values;
  });
  const fields = local.filter((f) => normalized.some((v) => v.has(f.ir))).map((f) => f.ir);
  return { fields, rows: normalized.map((v) => fields.map((f) => v.get(f))) };
}
