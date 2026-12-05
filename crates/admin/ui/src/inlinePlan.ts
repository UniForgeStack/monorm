// The row state of the inline forms, the change set of a save and the error routing: pure, so that the unit tests run it without a browser.
import type * as api from "./api";
// The `.ts` suffix lets the Node unit tests load this module; the bundler accepts it.
import { fromInput, toInput, widgetFor, type Input, type Zone } from "./format.ts";

/** One row of an inline on the form. `key` is null for a row that the server does not have yet. */
export interface Row {
  uid: number;
  key: string | null;
  /** The value of each form field as the server sent it. */
  loaded: api.Values;
  vals: Record<string, Input>;
  removed: boolean;
  flags: api.Flags;
  inlines: InlineState;
  /** The answer of a row-mode save that failed. */
  problems?: InlineProblems;
  busy?: boolean;
}

export type InlineState = Record<string, Row[]>;

let counter = 0;

export type Field = { f: api.FormField; column: api.Column; w: string };

/** The fields that a row shows: the form of the inline page without the fields that the parent fixes. */
export const fieldsOf = (inline: api.InlineInfo): Field[] =>
  (inline.form ?? []).flatMap((f) => {
    const column = inline.fields.find((c) => c.label === f.name);
    return column ? [{ f, column, w: widgetFor(f.widget ?? column.widget, column) }] : [];
  });

export const locked = (f: api.FormField, row: Row) => f.readonly || (row.key !== null && f.readonly_on_update);

export function made(inline: api.InlineInfo, zone: Zone, record?: api.InlineRows["rows"][number]): Row {
  const loaded: api.Values = {};
  for (const { column } of fieldsOf(inline)) loaded[column.label] = record ? record.values[inline.fields.findIndex((c) => c.label === column.label)] : null;
  const vals = Object.fromEntries(fieldsOf(inline).map(({ column, w }) => [column.label, toInput(loaded[column.label], w, zone)]));
  return { uid: ++counter, key: record?.key ?? null, loaded, vals, removed: false, flags: record?.flags ?? {}, inlines: startInlines(inline, record?.inlines, zone) };
}

/** The rows that the record has now, for each inline of the page. */
export function startInlines(meta: InlineOwner, rows: Record<string, api.InlineRows> | undefined, zone: Zone): InlineState {
  return Object.fromEntries((meta.inlines ?? []).map((i) => [i.name, (rows?.[i.name]?.rows ?? []).map((r) => made(i, zone, r))]));
}

/** The values to send for a row: only the changed fields, or all of them for a new row. */
export function collect(inline: api.InlineInfo, row: Row, zone: Zone): { set: api.Values; local: Record<string, string[]> } {
  const set: api.Values = {};
  const local: Record<string, string[]> = {};
  for (const { f, column: c, w } of fieldsOf(inline)) {
    if (locked(f, row)) continue;
    const blank = toInput(row.key === null ? null : row.loaded[c.label], w, zone);
    const needed = row.key === null && w === "checkbox" && f.required && !f.default;
    if (row.vals[c.label] === blank && !needed) continue;
    const out = fromInput(row.vals[c.label] ?? "", w, c.nullable, zone);
    if ("error" in out) local[c.label] = [out.error];
    else set[c.label] = out.value;
  }
  return { set, local };
}

export const loadedAll = (inline: api.InlineInfo, row: Row): api.Values => Object.fromEntries(fieldsOf(inline).map(({ column }) => [column.label, row.loaded[column.label]]));

export type InlineOwner = Pick<api.Resource, "inlines">;
export type Target = { uid: number; inline: api.InlineInfo; index: number; blocks: string[] };
export type Plan = { body?: api.InlineChanges; local: Record<string, string[]>; targets: Map<string, Target>; invalid: number };

export const allows = (inline: api.InlineInfo, row: Row, rule: string) => !(inline.can ?? []).includes(rule) || row.flags[rule] === true;
export const editable = (inline: api.InlineInfo, row: Row) =>
  inline.writable !== false && (row.key === null ? inline.ops?.includes("create") : inline.ops?.includes("update") && allows(inline, row, "change"));
export const removable = (inline: api.InlineInfo, row: Row) =>
  inline.writable !== false && inline.delete && inline.ops?.includes("delete") && allows(inline, row, "delete");
export const blockId = (name: string, owner?: number) => `inline-${owner ?? "form"}-${name}`;
export const rowId = (uid: number) => `inline-row-${uid}`;

/** Plan a save and retain the UI row for each path in that request. */
export function planInlines(meta: InlineOwner, state: InlineState, zone: Zone, owner?: number): Plan {
  const plan: Plan = { local: {}, targets: new Map(), invalid: 0 };
  plan.body = planChildren(meta, state, zone, plan, "", [], owner);
  return plan;
}

export function planChildren(meta: InlineOwner, state: InlineState, zone: Zone, plan: Plan, prefix: string, blocks: string[], owner?: number): api.InlineChanges | undefined {
  const body: api.InlineChanges = {};
  for (const inline of meta.inlines ?? []) {
    if (inline.save !== "with_parent" || inline.writable === false) continue;
    const part: api.InlineChanges[string] = { create: [], update: [], delete: [] };
    const ancestors = [...blocks, blockId(inline.name, owner)];
    let created = 0;
    for (const [index, row] of (state[inline.name] ?? []).entries()) {
      const path = `${prefix}${inline.name}[${row.key ?? `+${created}`}]`;
      const target = { uid: row.uid, inline, index, blocks: ancestors };
      if (row.removed) {
        if (row.key !== null && removable(inline, row)) {
          plan.targets.set(path, target);
          part.delete.push({ key: row.key, loaded: loadedAll(inline, row) });
        }
        continue;
      }
      if (!editable(inline, row)) continue;
      const { set, local } = collect(inline, row, zone);
      const errorsBefore = plan.invalid;
      const inlines = planChildren(inline, row.inlines, zone, plan, `${path}.`, ancestors, row.uid);
      const changed = Object.keys(set).length > 0 || inlines !== undefined;
      const invalid = Object.keys(local).length > 0 || plan.invalid > errorsBefore;
      if (!changed && !invalid) continue;
      plan.targets.set(path, target);
      for (const [field, messages] of Object.entries(local)) {
        plan.local[`${path}.${field}`] = messages;
        plan.invalid++;
      }
      if (row.key === null) {
        // Local-only errors need a distinct path too. No request is sent while any exist.
        created++;
        if (changed) part.create.push({ set, inlines });
      } else if (changed) part.update.push({ key: row.key, set, loaded: loadedAll(inline, row), inlines });
    }
    if (part.create.length + part.update.length + part.delete.length > 0) body[inline.name] = part;
  }
  return Object.keys(body).length > 0 ? body : undefined;
}

export type RowProblems = {
  fields: Record<string, string[]>;
  conflicts: NonNullable<api.ErrorBody["conflicts"]>;
  messages: string[];
};
export type ProblemItem = { key: string; label: string; target?: string };
export type InlineProblems = {
  rows: Map<number, RowProblems>;
  blocks: Set<string>;
  items: ProblemItem[];
  handled: Set<string>;
  form: string[];
};

/** Resolve each error key against the plan that was submitted, even if the form changes later. */
export function inlineProblems(body: api.ErrorBody, targets: Plan["targets"] = new Map()): InlineProblems {
  const result: InlineProblems = { rows: new Map(), blocks: new Set(), items: [], handled: new Set(), form: [] };
  const routedForm = new Set<string>();
  for (const key of new Set([...Object.keys(body.fields ?? {}), ...Object.keys(body.rows ?? {}), ...Object.keys(body.conflicts ?? {})])) {
    // Encoded keys can contain dots. Only a dot after the final bracket separates the field.
    const parsed = /^((?:[^.\[\]]+\[(?:\+\d+|[A-Za-z0-9%,._~-]+)\]\.)*[^.\[\]]+\[(?:\+\d+|[A-Za-z0-9%,._~-]+)\])(?:\.([^\[\]]+))?$/.exec(key);
    const target = targets.get(parsed?.[1] ?? "");
    if (!target) continue;
    const field = parsed ? parsed[2] : key;
    const column = target.inline.fields.find((c) => c.label === field);
    const row = result.rows.get(target.uid) ?? { fields: {}, conflicts: {}, messages: [] };
    const messages = body.fields?.[key] ?? body.rows?.[key] ?? [];
    const conflict = body.conflicts?.[key];
    if (field && target.inline.form?.some((f) => f.name === field)) {
      row.fields[field] = messages;
      if (conflict) row.conflicts[field] = conflict;
    } else {
      for (const m of body.rows?.[key] ?? []) routedForm.add(`${target.inline.label}: ${m}`);
      row.messages.push(...messages.map((m) => field ? `${field}: ${m}` : m));
      if (conflict) row.messages.push(`${column?.title ?? field}: Changed to ${conflict.current ?? "(empty)"} since you opened this record.`);
    }
    result.rows.set(target.uid, row);
    for (const block of target.blocks) result.blocks.add(block);
    result.handled.add(key);
    const label = `${target.inline.label}, row ${target.index + 1}`;
    result.items.push({ key, label: field ? `${label}: ${column?.title ?? field}` : label, target: rowId(target.uid) });
  }
  result.form = (body.form ?? []).filter((m) => !routedForm.has(m));
  return result;
}
