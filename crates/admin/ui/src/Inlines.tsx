import { Trash2, Undo2, X } from "lucide-react";
import { useEffect, useState, type Dispatch, type SetStateAction } from "react";
import * as api from "./api";
import { cell, fromInput, toInput, widgetFor, type Input, type Zone } from "./format";
import { ValueControl } from "./controls";
import { Picker } from "./relations";
import { Link, detailUrl } from "./router";
import { Alert, Button, message } from "./ui";
import { Card, CardContent, CardHeader, CardTitle } from "./components/ui/card";
import { sectionCard } from "./components/section";
import { Collapsible } from "./components/ui/collapsible";
import { Label } from "./components/ui/label";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "./components/ui/table";
import { cn } from "./lib/utils";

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

type Field = { f: api.FormField; column: api.Column; w: string };

/** The fields that a row shows: the form of the inline page without the fields that the parent fixes. */
const fieldsOf = (inline: api.InlineInfo): Field[] =>
  (inline.form ?? []).flatMap((f) => {
    const column = inline.fields.find((c) => c.label === f.name);
    return column ? [{ f, column, w: widgetFor(f.widget ?? column.widget, column) }] : [];
  });

const locked = (f: api.FormField, row: Row) => f.readonly || (row.key !== null && f.readonly_on_update);

function made(inline: api.InlineInfo, zone: Zone, record?: api.InlineRows["rows"][number]): Row {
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
function collect(inline: api.InlineInfo, row: Row, zone: Zone): { set: api.Values; local: Record<string, string[]> } {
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

const loadedAll = (inline: api.InlineInfo, row: Row): api.Values => Object.fromEntries(fieldsOf(inline).map(({ column }) => [column.label, row.loaded[column.label]]));

type InlineOwner = Pick<api.Resource, "inlines">;
type Target = { uid: number; inline: api.InlineInfo; index: number; blocks: string[] };
type Plan = { body?: api.InlineChanges; local: Record<string, string[]>; targets: Map<string, Target>; invalid: number };

const allows = (inline: api.InlineInfo, row: Row, rule: string) => !(inline.can ?? []).includes(rule) || row.flags[rule] === true;
const editable = (inline: api.InlineInfo, row: Row) =>
  inline.writable !== false && (row.key === null ? inline.ops?.includes("create") : inline.ops?.includes("update") && allows(inline, row, "change"));
const removable = (inline: api.InlineInfo, row: Row) =>
  inline.writable !== false && inline.delete && inline.ops?.includes("delete") && allows(inline, row, "delete");
const blockId = (name: string, owner?: number) => `inline-${owner ?? "form"}-${name}`;
const rowId = (uid: number) => `inline-row-${uid}`;

/** Plan a save and retain the UI row for each path in that request. */
export function planInlines(meta: InlineOwner, state: InlineState, zone: Zone, owner?: number): Plan {
  const plan: Plan = { local: {}, targets: new Map(), invalid: 0 };
  plan.body = planChildren(meta, state, zone, plan, "", [], owner);
  return plan;
}

function planChildren(meta: InlineOwner, state: InlineState, zone: Zone, plan: Plan, prefix: string, blocks: string[], owner?: number): api.InlineChanges | undefined {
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

type RowProblems = {
  fields: Record<string, string[]>;
  conflicts: NonNullable<api.ErrorBody["conflicts"]>;
  messages: string[];
};
type ProblemItem = { key: string; label: string; target?: string };
type InlineProblems = {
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

export function ProblemLink({ item }: { item: ProblemItem }) {
  const id = item.target;
  if (!id) return item.label;
  return (
    <a href={`#${id}`} onClick={(e) => {
      e.preventDefault();
      const target = document.getElementById(id);
      if (!target) return;
      // A user can fold a section again after a save opens it.
      let reopened = false;
      for (let block = target.closest(".inline"); block; block = block.parentElement?.closest(".inline") ?? null) {
        const trigger = block.querySelector<HTMLButtonElement>(':scope > button[aria-expanded="false"]');
        if (!trigger) continue;
        trigger.click();
        reopened = true;
      }
      if (reopened) requestAnimationFrame(() => target.focus());
      else target.focus();
    }}>{item.label}</a>
  );
}

type Cell = { id: string; compact: boolean; field: Field; value: Input; disabled: boolean; errors: string[]; inline: api.InlineInfo; site: api.Site | undefined; set: (v: Input) => void };

/** The control of one field of a row. A file field has none here: a change set carries no file. */
function Control({ id, compact, field: { f, column: c, w }, value, disabled, errors, inline, site, set }: Cell) {
  if (f.file) return <span className="muted">Upload it on its own page</span>;
  if (f.relation) {
    return (
      <>
        {compact && <Label className="sr-only" htmlFor={id}>{c.title}</Label>}
        <Picker
          id={id}
          resource={inline.model}
          relation={f.relation}
          target={site?.resources.find((r) => r.name === f.relation?.target)}
          value={String(value)}
          nullable={c.nullable}
          disabled={disabled}
          invalid={errors.length > 0}
          described={`${id}-msg`}
          onChange={set}
        />
      </>
    );
  }
  return <ValueControl w={w} column={c} value={value} set={set} blank={c.nullable ? "—" : "Choose…"} id={id} name={c.label} disabled={disabled} invalid={errors.length > 0} described={`${id}-msg`} label={c.title} maxLength={f.max_length} rows={compact ? 1 : 3} />;
}

/** The inlines of a form or of an inline row. */
export function InlineSections({ meta, state, setState, problems, zone, site, parentKey, owner, enabled = true }: {
  meta: InlineOwner & { name: string };
  state: InlineState;
  setState: Dispatch<SetStateAction<InlineState>>;
  problems: InlineProblems;
  zone: Zone;
  site: api.Site | undefined;
  parentKey?: string;
  owner?: number;
  enabled?: boolean;
}) {
  return (
    <>
      {(meta.inlines ?? []).filter((i) => i.form).map((i) => (
        <InlineBlock key={i.name} inline={i} resource={meta.name} rows={state[i.name] ?? []} setRows={(f) => setState((s) => ({ ...s, [i.name]: f(s[i.name] ?? []) }))} problems={problems} zone={zone} site={site} parentKey={parentKey} owner={owner} enabled={enabled} />
      ))}
    </>
  );
}

function InlineBlock({ inline, resource, rows, setRows, problems, zone, site, parentKey, owner, enabled }: {
  inline: api.InlineInfo;
  resource: string;
  rows: Row[];
  setRows: (f: (rows: Row[]) => Row[]) => void;
  problems: InlineProblems;
  zone: Zone;
  site: api.Site | undefined;
  parentKey?: string;
  owner?: number;
  enabled: boolean;
}) {
  const fields = fieldsOf(inline);
  const writable = enabled && inline.writable !== false;
  const rowMode = inline.save === "row";
  const compact = inline.depth > 1 && !inline.inlines?.length;
  const mayAdd = writable && inline.ops?.includes("create");
  const live = rows.filter((r) => !r.removed).length;
  const full = live >= inline.max;
  const id = blockId(inline.name, owner);
  const [open, setOpen] = useState(!inline.collapsed);
  useEffect(() => {
    if (problems.blocks.has(id)) setOpen(true);
  }, [problems, id]);
  const problemsOf = (r: Row) => (r.problems ?? problems).rows.get(r.uid);
  const errorsOf = (r: Row, label: string) => problemsOf(r)?.fields[label] ?? [];
  const conflictOf = (r: Row, label: string) => problemsOf(r)?.conflicts[label];
  const patch = (uid: number, f: (r: Row) => Row) => setRows((all) => all.map((r) => r.uid === uid ? f(r) : r));
  const canEdit = (r: Row) => enabled && editable(inline, r);

  const add = () => setRows((all) => [...all, made(inline, zone)]);
  const remove = (r: Row) => r.key === null
    ? setRows((all) => all.filter((x) => x.uid !== r.uid))
    : patch(r.uid, (x) => ({ ...x, removed: !x.removed }));

  /** Row mode uses the row as the root of the request, so its children's paths are relative to it. */
  const rowPlans = new Map(rowMode ? rows.flatMap((r, index) => {
    if (!canEdit(r)) return [];
    const plan = planInlines(inline, r.inlines, zone, r.uid);
    plan.targets.set("", { uid: r.uid, inline, index, blocks: [id] });
    const values = collect(inline, r, zone);
    Object.assign(plan.local, values.local);
    return [[r.uid, { ...plan, set: values.set }] as const];
  }) : []);

  const settle = async (r: Row, targets: Plan["targets"], run: (parent: string) => Promise<{ key: string } | null>) => {
    if (parentKey === undefined) return;
    patch(r.uid, (x) => ({ ...x, busy: true, problems: undefined }));
    try {
      const done = await run(parentKey);
      if (done === null) return setRows((all) => all.filter((x) => x.uid !== r.uid));
      const fresh = (await api.detail(resource, parentKey)).inlines?.[inline.name]?.rows.find((x) => x.key === done.key);
      patch(r.uid, () => ({ ...(fresh ? made(inline, zone, fresh) : r), uid: r.uid, key: done.key, busy: false }));
    } catch (e) {
      const body = e instanceof api.ApiError ? e.body : {};
      const issues = inlineProblems(body, targets);
      if (issues.form.length === 0 && issues.items.length === 0) issues.form.push(message(e));
      patch(r.uid, (x) => ({ ...x, busy: false, problems: issues }));
    }
  };
  const saveRow = (r: Row) => {
    const plan = rowPlans.get(r.uid);
    if (!plan) return;
    if (Object.keys(plan.local).length > 0) {
      return patch(r.uid, (x) => ({ ...x, problems: inlineProblems({ fields: plan.local }, plan.targets) }));
    }
    const key = r.key;
    return settle(r, plan.targets, (parent) => key === null
      ? api.rowCreate(resource, parent, inline.name, plan.set, plan.body)
      : api.rowUpdate(resource, parent, inline.name, key, plan.set, loadedAll(inline, r), plan.body));
  };
  const deleteRow = (r: Row, key: string) => settle(
    r,
    new Map([["", { uid: r.uid, inline, index: rows.indexOf(r), blocks: [id] }]]),
    async (parent) => {
      await api.rowDestroy(resource, parent, inline.name, key, loadedAll(inline, r));
      return null;
    },
  );
  const dirty = (r: Row) => {
    const plan = rowPlans.get(r.uid);
    return plan && (plan.body || Object.keys(plan.set).length > 0 || Object.keys(plan.local).length > 0);
  };

  const control = (r: Row, x: Field) => (
    <Control
      id={`i-${inline.name}-${r.uid}-${x.column.label}`}
      compact={compact}
      field={x}
      value={r.vals[x.column.label] ?? ""}
      disabled={!canEdit(r) || locked(x.f, r) || r.removed || !!r.busy}
      errors={errorsOf(r, x.column.label)}
      inline={inline}
      site={site}
      set={(v) => patch(r.uid, (y) => ({ ...y, vals: { ...y.vals, [x.column.label]: v } }))}
    />
  );
  const messages = (r: Row, { column }: Field) => {
    const conflict = conflictOf(r, column.label);
    return (
      <div id={`i-${inline.name}-${r.uid}-${column.label}-msg`}>
        {errorsOf(r, column.label).map((m) => <p key={m} className="msg msg-error m-0 text-sm text-destructive">{m}</p>)}
        {conflict && (
          <p className="msg msg-error m-0 text-sm text-destructive">
            Changed to <code>{cell(conflict.current, column, zone) || "(empty)"}</code> since you opened this record.
          </p>
        )}
      </div>
    );
  };
  const actions = (r: Row) => {
    const label = r.removed ? "Keep" : r.key === null ? "Remove" : "Delete";
    const Icon = r.removed ? Undo2 : r.key === null ? X : Trash2;
    return (
      <div className="flex items-center gap-2 whitespace-nowrap">
        {r.key !== null && inline.link && <Link className="text-sm" href={detailUrl(inline.link, r.key)}>Open</Link>}
        {rowMode && parentKey !== undefined && canEdit(r) && <Button type="button" variant="plain" size="sm" disabled={r.busy || !dirty(r)} onClick={() => void saveRow(r)}>Save row</Button>}
        {enabled && (r.key === null || removable(inline, r)) && (
          <Button type="button" variant="plain" size="sm" disabled={r.busy} aria-label={compact ? label : undefined} title={compact ? label : undefined} onClick={() => (rowMode && r.key !== null ? void deleteRow(r, r.key) : remove(r))}>
            {compact ? <Icon className="size-4" aria-hidden="true" /> : label}
          </Button>
        )}
      </div>
    );
  };
  const rowProblems = (r: Row) => (
    <>
      {[...(r.problems?.form ?? []), ...(problemsOf(r)?.messages ?? [])].map((m) => <Alert key={m}>{m}</Alert>)}
      {r.problems && r.problems.items.some((item) => item.target !== rowId(r.uid)) && (
        <ul className="my-2 list-disc pl-5 text-sm">
          {r.problems.items.filter((item) => item.target !== rowId(r.uid)).map((item) => <li key={item.key}><ProblemLink item={item} /></li>)}
        </ul>
      )}
    </>
  );

  const body = (
    <>
      {!writable && inline.read_only_reason && <p className="m-0 mb-3 text-sm text-muted-foreground" role="note">Read-only here: {inline.read_only_reason}</p>}
      {rowMode && parentKey === undefined && mayAdd && <p className="m-0 mb-3 text-sm text-muted-foreground">Save the record first. Then add {inline.label.toLowerCase()} one row at a time.</p>}
      {(compact || inline.style === "table") && rows.length > 0 ? (
        <Table className={compact ? "[&_input:not([type=checkbox])]:h-7 [&_input]:px-2 [&_input]:py-1 [&_select]:h-7 [&_select]:py-0 [&_textarea]:min-h-7 [&_textarea]:py-1 [&_td]:px-2 [&_td]:py-1 [&_th]:h-8 [&_th]:px-2" : undefined}>
          <TableHeader>
            <TableRow>{fields.map(({ column }) => <TableHead key={column.label} scope="col">{column.title}</TableHead>)}<TableHead scope="col"><span className="sr-only">Row actions</span></TableHead></TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((r) => (
              <TableRow key={r.uid} id={rowId(r.uid)} tabIndex={-1} className={r.removed ? "inline-removed opacity-50" : undefined}>
                {fields.map((x) => <TableCell key={x.column.label} className={cn("align-top whitespace-normal", compact ? "min-w-24" : "min-w-40")}>{control(r, x)}{messages(r, x)}</TableCell>)}
                <TableCell className="align-top">{actions(r)}{rowProblems(r)}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      ) : (
        rows.map((r) => (
          <fieldset key={r.uid} id={rowId(r.uid)} tabIndex={-1} className={cn("section mb-3 rounded-lg border border-border p-4", r.removed && "inline-removed opacity-50")}>
            {fields.map((x) => (
              <div key={x.column.label} className="mb-3 grid gap-1.5">
                <Label htmlFor={`i-${inline.name}-${r.uid}-${x.column.label}`}>{x.column.title}</Label>
                {control(r, x)}
                {messages(r, x)}
              </div>
            ))}
            {actions(r)}
            {rowProblems(r)}
            {!!inline.inlines?.length && (
              <InlineSections meta={inline} state={r.inlines} setState={(set) => patch(r.uid, (current) => ({
                ...current, inlines: typeof set === "function" ? set(current.inlines) : set,
              }))} problems={r.problems ?? problems} zone={zone} site={site} owner={r.uid} enabled={!!canEdit(r) && !r.removed && !r.busy} />
            )}
          </fieldset>
        ))
      )}
      {mayAdd && (!rowMode || parentKey !== undefined) && (
        <p className="m-0 mt-3 flex items-center gap-2">
          <Button type="button" variant="plain" disabled={full} onClick={add}>Add row</Button>
          {full && <span className="text-sm text-muted-foreground">At most {inline.max} rows.</span>}
        </p>
      )}
    </>
  );
  return (
    <Collapsible className={cn("section inline block!", owner === undefined ? sectionCard : "mt-3 rounded-lg border border-border p-3")} title={owner === undefined ? inline.label : `${inline.label} (${live})`} open={open} onOpenChange={setOpen}>
      {body}
    </Collapsible>
  );
}

/** The rows of the inlines on the detail page, read-only. */
export function InlineRowsView({ meta, rows, zone }: { meta: InlineOwner; rows: Record<string, api.InlineRows> | undefined; zone: Zone }) {
  return (meta.inlines ?? []).map((inline) => {
    const records = rows?.[inline.name];
    return records && <InlineRowsBlock key={inline.name} inline={inline} records={records} zone={zone} />;
  });
}

function InlineRowsBlock({ inline, records, zone }: { inline: api.InlineInfo; records: api.InlineRows; zone: Zone }) {
  const [open, setOpen] = useState(false);
  const columns = inline.fields.length + (records.link ? 1 : 0);
  const body = (
    <>
      {records.rows.length === 0 ? (
        <p className="m-0 text-sm text-muted-foreground">None.</p>
      ) : (
        <Table>
          <TableHeader><TableRow>{inline.fields.map((c) => <TableHead key={c.label} scope="col">{c.title}</TableHead>)}{records.link && <TableHead scope="col"><span className="sr-only">Open</span></TableHead>}</TableRow></TableHeader>
          <TableBody>
            {records.rows.map((row) => <DetailInlineRow key={row.key} inline={inline} link={records.link} row={row} columns={columns} zone={zone} />)}
          </TableBody>
        </Table>
      )}
      {records.truncated && <p className="m-0 mt-2 text-sm text-muted-foreground">Only the first {inline.max} rows show.</p>}
    </>
  );
  if (inline.depth > 1) {
    return (
      <Collapsible className="my-2 rounded-lg border border-border p-3" title={`${inline.label} (${records.rows.length})`} open={open} onOpenChange={setOpen}>
        {body}
      </Collapsible>
    );
  }
  return (
    <Card className="mt-4" role="region" aria-labelledby={`iv-${inline.name}`}>
      <CardHeader><CardTitle id={`iv-${inline.name}`}>{inline.label}</CardTitle></CardHeader>
      <CardContent>{body}</CardContent>
    </Card>
  );
}

function DetailInlineRow({ inline, link, row, columns, zone }: {
  inline: api.InlineInfo;
  link: string | null;
  row: api.InlineRows["rows"][number];
  columns: number;
  zone: Zone;
}) {
  return (
    <>
      <TableRow>
        {inline.fields.map((c, n) => <TableCell key={c.label}>{cell(row.values[n], c, zone) || <span className="text-muted-foreground">{c.empty ?? "—"}</span>}</TableCell>)}
        {link && <TableCell><Link href={detailUrl(link, row.key)}>Open</Link></TableCell>}
      </TableRow>
      {row.inlines && Object.keys(row.inlines).length > 0 && (
        <TableRow>
          <TableCell colSpan={columns} className="whitespace-normal"><InlineRowsView meta={inline} rows={row.inlines} zone={zone} /></TableCell>
        </TableRow>
      )}
    </>
  );
}
