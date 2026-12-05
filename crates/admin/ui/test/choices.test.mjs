// The text of an enum value (src/format.ts): the `@label` of the member, else the value as it is.
import assert from "node:assert/strict";
import { test } from "node:test";

import { cell, choiceHelp, choiceTitle } from "../src/format.ts";

const column = { widget: "select", array: false, type: "string", choice_titles: { open: "Open now", CLOSED: "Done" } };

test("a cell and an option show the label, and a member with no label shows its value", () => {
  assert.equal(cell("open", column, "utc"), "Open now");
  assert.equal(cell("CLOSED", column, "utc"), "Done");
  assert.equal(cell("held", column, "utc"), "held");
  assert.equal(choiceTitle(column, "open"), "Open now");
  assert.equal(choiceTitle({}, "open"), "open");
});

test("a list of enum values shows each label", () => {
  assert.equal(cell(["open", "held"], { ...column, array: true }, "utc"), "Open now, held");
});

test("an option shows the comment of its member as help, and a member with none has no help", () => {
  const withHelp = { choice_help: { open: "Waits for a clerk" } };
  assert.equal(choiceHelp(withHelp, "open"), "Waits for a clerk");
  assert.equal(choiceHelp(withHelp, "held"), undefined);
  assert.equal(choiceHelp({}, "open"), undefined);
});
