import { Trash2, Undo2, X } from "lucide-react";
import { useEffect, useState, type Dispatch, type SetStateAction } from "react";
import * as api from "./api";
import { cell, type Input, type Zone } from "./format";
import { ValueControl } from "./controls";
import { Picker } from "./relations";
import { blockId, fieldsOf, editable, removable, rowId, collect, loadedAll, made, locked, planInlines, inlineProblems, type Field, type InlineOwner, type InlineProblems, type InlineState, type Plan, type ProblemItem, type Row } from "./inlinePlan";
import { Link, detailUrl } from "./router";
import { Alert, Button, message } from "./ui";
import { Card, CardContent, CardHeader, CardTitle } from "./components/ui/card";
import { sectionCard } from "./components/section";
import { Collapsible } from "./components/ui/collapsible";
import { Label } from "./components/ui/label";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "./components/ui/table";
import { cn } from "./lib/utils";

/** One row of an inline on the form. `key` is null for a row that the server does not have yet. */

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
