// Unit tests of the inline save plan and the error routing (src/inlinePlan.ts): three levels of rows, removed rows and the `[+n]` paths.
import assert from "node:assert/strict";
import { test } from "node:test";

import { inlineProblems, made, planInlines, startInlines } from "../src/inlinePlan.ts";

const inline = (name, field, inlines = []) => ({
  name,
  label: name,
  save: "with_parent",
  writable: true,
  delete: true,
  ops: ["create", "update", "delete"],
  fields: [{ label: field, title: field[0].toUpperCase() + field.slice(1), type: "string", widget: "text", nullable: false }],
  form: [{ name: field, widget: "text" }],
  inlines,
});
const rewards = inline("rewards", "percent");
const tiers = inline("tiers", "title", [rewards]);
const offer = { inlines: [tiers] };
const record = (key, value, inlines) => ({ key, values: [value], flags: { change: true, delete: true }, inlines });
const list = (...rows) => ({ rows });

/** A new row of `meta` with its text field set. */
const newRow = (meta, value) => {
  const row = made(meta, "utc");
  row.vals[meta.fields[0].label] = value;
  return row;
};
const plan = (state) => planInlines(offer, state, "utc");

test("a new reward under an existing tier has a three-level path, and its error routes to its row", () => {
  const state = startInlines(offer, { tiers: list(record("7", "Gold", { rewards: list(record("70", "5")) })) }, "utc");
  state.tiers[0].inlines.rewards.push(newRow(rewards, "9"));
  const p = plan(state);
  assert.deepEqual(p.body.tiers.update[0].inlines.rewards.create, [{ set: { percent: "9" }, inlines: undefined }]);
  assert.deepEqual([...p.targets.keys()], ["tiers[7].rewards[+0]", "tiers[7]"]);
  const problems = inlineProblems({ fields: { "tiers[7].rewards[+0].percent": ["Too high"] } }, p.targets);
  const reward = state.tiers[0].inlines.rewards[1];
  assert.deepEqual(problems.rows.get(reward.uid).fields, { percent: ["Too high"] });
  assert.deepEqual([...problems.blocks].length, 2);
  assert.deepEqual(problems.items.map((i) => i.label), ["rewards, row 2: Percent"]);
  assert.equal(problems.items[0].target, `inline-row-${reward.uid}`);
});

test("the new rows of a level count from zero and a removed new row takes no index", () => {
  const state = startInlines(offer, undefined, "utc");
  const [a, b, c] = ["A", "B", "C"].map((v) => newRow(tiers, v));
  a.removed = true;
  state.tiers.push(a, b, c);
  b.inlines.rewards.push(newRow(rewards, "1"));
  c.inlines.rewards.push(newRow(rewards, "2"));
  const p = plan(state);
  assert.deepEqual([...p.targets.keys()], ["tiers[+0].rewards[+0]", "tiers[+0]", "tiers[+1].rewards[+0]", "tiers[+1]"]);
  assert.equal(p.targets.get("tiers[+0]").uid, b.uid);
  assert.equal(p.targets.get("tiers[+1]").uid, c.uid);
  assert.deepEqual(p.body.tiers.create.map((t) => t.set.title), ["B", "C"]);
});

test("a removed middle tier is a delete, and its rows send nothing", () => {
  const state = startInlines(offer, { tiers: list(record("1", "Bronze"), record("2", "Silver", { rewards: list(record("20", "3")) }), record("3", "Gold")) }, "utc");
  state.tiers[1].removed = true;
  state.tiers[1].inlines.rewards[0].vals.percent = "99";
  state.tiers.push(newRow(tiers, "Platinum"));
  const p = plan(state);
  assert.deepEqual(p.body.tiers.delete.map((d) => d.key), ["2"]);
  assert.deepEqual(p.body.tiers.update, []);
  assert.deepEqual([...p.targets.keys()], ["tiers[2]", "tiers[+0]"]);
  // The error of the last row names the row by its place in the form, not in the request.
  const problems = inlineProblems({ rows: { "tiers[+0]": ["Name taken"] } }, p.targets);
  assert.deepEqual(problems.items.map((i) => i.label), ["tiers, row 4"]);
  assert.deepEqual(problems.rows.get(state.tiers[3].uid).messages, ["Name taken"]);
  assert.deepEqual(problems.form, []);
});

test("a key with dots and escapes is one segment, and only the dot after the last bracket splits the field", () => {
  const state = startInlines(offer, { tiers: list(record("a.b%2Cc", "Odd", { rewards: list(record("x.y", "1")) })) }, "utc");
  state.tiers[0].inlines.rewards[0].vals.percent = "2";
  const p = plan(state);
  assert.deepEqual([...p.targets.keys()], ["tiers[a.b%2Cc].rewards[x.y]", "tiers[a.b%2Cc]"]);
  const problems = inlineProblems({ fields: { "tiers[a.b%2Cc].rewards[x.y].percent": ["Bad"] } }, p.targets);
  assert.deepEqual(problems.rows.get(state.tiers[0].inlines.rewards[0].uid).fields, { percent: ["Bad"] });
});

test("a key that the plan does not hold is left to the form", () => {
  const state = startInlines(offer, { tiers: list(record("7", "Gold")) }, "utc");
  state.tiers[0].vals.title = "Silver";
  const p = plan(state);
  const problems = inlineProblems({ fields: { "tiers[9].title": ["Gone"], title: ["Top level"] }, form: ["Failed"] }, p.targets);
  assert.equal(problems.rows.size, 0);
  assert.equal(problems.handled.size, 0);
  assert.deepEqual(problems.form, ["Failed"]);
});
