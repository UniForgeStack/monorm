import assert from "node:assert/strict";
import { test } from "node:test";

import { Decimal, Duration, load, type Type } from "vali";

import { types } from "./generated/scalars.js";
import { issues } from "./issues.js";

const box = (name: string) => types[`${name}Box` as keyof typeof types] as Type<unknown>;
const at = (text: string) => new Date(text);

// The type, the value of JavaScript, and the JSON of it.
const VALUES: [string, unknown, string][] = [
  ["Int", -5, "-5"],
  ["BigInt", 2n ** 63n - 1n, "9223372036854775807"],
  ["Float", 1.5, "1.5"],
  ["Float", 1e300, "1e+300"],
  ["Decimal", new Decimal("-12345678901234567890.123456789"), '"-12345678901234567890.123456789"'],
  ["Boolean", true, "true"],
  ["String", 'né\n"\u{1f600}\ufffd', '"né\\n\\"\u{1f600}\ufffd"'],
  ["String", "é".repeat(5000), `"${"é".repeat(5000)}"`],
  ["DateTime", at("2026-01-02T03:04:05.678Z"), '"2026-01-02T03:04:05.678000Z"'],
  ["DateTime", at("0001-01-01T00:00:00Z"), '"0001-01-01T00:00:00Z"'],
  ["Date", at("2026-01-02T00:00:00Z"), '"2026-01-02"'],
  ["Date", at("1905-01-02T00:00:00Z"), '"1905-01-02"'],
  ["Time", at("1970-01-01T09:30:01.005Z"), '"09:30:01.005000"'],
  ["Duration", Duration.fromMicros(3_600_000_000n), '"PT1H"'],
  ["Uuid", "12345678-1234-5678-1234-567812345678", '"12345678-1234-5678-1234-567812345678"'],
  ["Bytes", new Uint8Array([0, 255, 97, 98]), '"AP9hYg=="'],
  ["Bytes", new Uint8Array(), '""'],
  ["Json", { a: [1, 2.5, null, true, "x", {}] }, '{"a":[1,2.5,null,true,"x",{}]}'],
];

test("a scalar goes through each function", () => {
  for (const [name, value, written] of VALUES) {
    for (const mode of ["strict", "lax"] as const) {
      const target = box(name);
      const made = target.parse({ v: value, many: [value, value] }, { mode });
      assert.deepEqual(made, { v: value, many: [value, value] }, name);
      assert.deepEqual(target.dump(made), made, name);
      const text = target.dumpJson(made);
      assert.equal(text, `{"v":${written},"many":[${written},${written}]}`);
      assert.deepEqual(target.parseJson(text, { mode }), made, name);
      assert.deepEqual(target.parseJson(new TextEncoder().encode(text), { mode }), made, name);
    }
  }
});

test("a value that does not fit is an issue in each function", () => {
  const wrong: [string, unknown[]][] = [
    ["Int", [true, 1.5, 2 ** 31, 2 ** 53, 2n ** 31n, 2n ** 64n, NaN]],
    ["BigInt", [2 ** 53, -(2 ** 53), 1.5, 2n ** 63n, Infinity]],
    ["Float", [NaN, Infinity, true, 1n]],
    ["Decimal", [new Decimal("NaN"), new Decimal("-Infinity"), true, {}]],
    ["Boolean", [1, new Boolean(true)]],
    ["String", [5, new String("a"), "\ud800", Symbol("a"), () => "a"]],
    ["DateTime", [new Date(NaN), at("0000-01-01T00:00:00Z"), at("+010000-01-01T00:00:00Z"), 5]],
    ["Date", [new Date(NaN), at("2026-01-02T03:04:05Z")]],
    ["Time", [new Date(NaN), at("1970-01-02T00:00:00Z")]],
    ["Duration", [5, 5n, at("1970-01-01T00:00:00Z"), Object.create(Duration.prototype)]],
    ["Uuid", [5]],
    ["Bytes", [new Uint16Array(1), new ArrayBuffer(1), [1]]],
    ["Json", [NaN, 1n, at("2026-01-02T00:00:00Z"), new Map(), new Set(), Symbol("a"), () => 1, new Decimal(1), new Uint8Array(1), Duration.fromMicros(1n)]],
  ];
  for (const [name, values] of wrong) {
    for (const [index, v] of values.entries()) {
      const target = box(name);
      for (const run of [() => target.parse({ v }), () => target.dump({ v }), () => target.dumpJson({ v })]) {
        assert.deepEqual(issues(run), [["v", "type"]], `${name} ${index}`);
      }
    }
  }
});

test("a number and a bigint", () => {
  assert.equal(types.IntBox.parse({ v: 5n }).v, 5);
  assert.equal(types.BigIntBox.parse({ v: Number.MAX_SAFE_INTEGER }).v, 9007199254740991n);
  assert.equal(types.FloatBox.parse({ v: 2 }).v, 2);
  assert.ok(Object.is(types.FloatBox.parse({ v: -0 }).v, -0));
  assert.ok(Object.is(types.IntBox.parse({ v: -0 }).v, 0));
  assert.ok(types.DecimalBox.parse({ v: 2 }).v.equals(2));
});

test("a value of `Json` is the one of `JSON.parse`", () => {
  for (const text of ["1", "-0.5", "9007199254740993", "1e21", "123456789012345678901234567890", "1e999"]) {
    assert.deepEqual(types.JsonBox.parseJson(`{"v":${text}}`).v, JSON.parse(text));
  }
  for (const n of [1, 0, 1e20, 9007199254740992, 1.5, 1e21, 5e-324, 1e300]) {
    assert.equal(JSON.parse(types.JsonBox.dumpJson({ v: n })).v, n);
  }
  assert.equal(types.JsonBox.dumpJson({ v: 1 }), '{"v":1}');
});

test("a decimal has all its digits", () => {
  const digits = `0.${"123456789".repeat(20)}`;
  assert.equal(types.DecimalBox.parseJson(`{"v":"${digits}"}`).v.toFixed(), digits);
  for (const text of ["1e400", "-0", "0.000", "1e-400"]) {
    const { v } = types.DecimalBox.parse({ v: new Decimal(text) });
    assert.ok(v instanceof Decimal && v.equals(text));
    assert.ok(types.DecimalBox.parseJson(types.DecimalBox.dumpJson({ v })).v.equals(text));
  }
});

test("a decimal keeps the zeros at its end", () => {
  const { DecimalBox } = types;
  for (const text of ["1.50", "-100.00", "0.000", "20", "1.5"]) {
    const json = `{"v":"${text}"}`;
    const parsed = DecimalBox.parseJson(json);
    assert.equal(DecimalBox.dumpJson(parsed), json);
    assert.equal(DecimalBox.dumpJson(DecimalBox.check(parsed)), json);
    assert.equal(DecimalBox.dumpJson(DecimalBox.parse(DecimalBox.dump(parsed))), json);
    // The value is an ordinary one for each other user of it.
    assert.deepEqual(parsed.v, new Decimal(text));
    assert.deepEqual(Object.keys(parsed.v), Object.keys(new Decimal(text)));
    assert.ok(parsed.v.equals(text));
  }
  const { v } = DecimalBox.parse({ v: "1.50" });
  assert.equal(DecimalBox.dumpJson({ v: v.plus(1) }), '{"v":"2.5"}');
  assert.equal(DecimalBox.dumpJson({ v: v.neg() }), '{"v":"-1.5"}');
});

test("the zeros of a decimal have no effect on a rule", () => {
  const { type } = load({ format: 1, mode: "strict", schema: 'type A {\n v Decimal @default(1.50) @range(1.5, 2.0)\n @@check(v != 1.7)\n}' });
  const A = type<{ v: Decimal }>("A");
  assert.equal(A.dumpJson(A.parse({})), '{"v":"1.50"}');
  for (const v of ["1.5", "1.500", "2.000"]) assert.equal(A.dumpJson(A.check(A.parse({ v }))), `{"v":"${v}"}`);
  assert.deepEqual(issues(() => A.parse({ v: "2.010" })), [["v", "range"]]);
  assert.deepEqual(issues(() => A.parse({ v: "1.70" })), [["", "check"]]);
});

test("a decimal of another copy of the class", () => {
  const Other = Decimal.clone({ precision: 5 });
  const { v } = types.DecimalBox.parse({ v: new Other("1.25") });
  assert.ok(v instanceof Decimal && v.equals("1.25"));
});

test("a `Date` keeps the microseconds until its time changes", () => {
  const { DateTimeBox, TimeBox } = types;
  for (const [target, text, iso, us] of [
    [DateTimeBox, "2026-01-02T03:04:05.678901Z", "2026-01-02T03:04:05.678Z", 901],
    [DateTimeBox, "1969-12-31T23:59:59.999999Z", "1969-12-31T23:59:59.999Z", 999],
    [DateTimeBox, "0001-01-01T00:00:00.000001Z", "0001-01-01T00:00:00.000Z", 1],
    [DateTimeBox, "2026-01-02T03:04:05.678000Z", "2026-01-02T03:04:05.678Z", undefined],
    [TimeBox, "09:30:01.005999", "1970-01-01T09:30:01.005Z", 999],
    [TimeBox, "09:30:01.005000", "1970-01-01T09:30:01.005Z", undefined],
  ] as const) {
    const json = `{"v":"${text}"}`;
    const parsed = target.parseJson(json);
    assert.equal(parsed.v.toISOString(), iso);
    assert.equal(Reflect.get(parsed.v, "date:micros"), us);
    assert.equal(Reflect.get(parsed.v, "date:micros-ms"), us && parsed.v.getTime());
    assert.deepEqual(Object.keys(parsed.v), []);
    for (const made of [parsed, target.parse({ v: text }), target.check(parsed), target.parse(parsed), target.parse(target.dump(parsed))]) {
      assert.equal(target.dumpJson(made), json);
    }
    const changed = new Date(parsed.v);
    assert.equal(target.dumpJson({ v: changed }), target.dumpJson(target.parse({ v: text.replace(/\d{3}(Z?)$/, "000$1") })));
    parsed.v.setTime(parsed.v.getTime() + 1);
    assert.equal(target.dumpJson(parsed), target.dumpJson({ v: new Date(parsed.v.getTime()) }));
  }
  assert.equal(types.DurationBox.parseJson('{"v":"PT0.000001S"}').v.micros, 1n);
  const wrong = new Date(0);
  Object.defineProperties(wrong, { "date:micros": { value: 1500 }, "date:micros-ms": { value: 0 } });
  assert.deepEqual(issues(() => DateTimeBox.parse({ v: wrong })), [["v", "type"]]);
});

test("a check compares the microseconds", () => {
  for (const [scalar, day, end] of [["DateTime", "2026-01-02T", "Z"], ["Time", "", ""]] as const) {
    const A = load({ format: 1, mode: "strict", schema: `type A {\n v ${scalar}\n w ${scalar}\n @@check(v < w)\n}` }).type<{ v: Date; w: Date }>("A");
    const [low, high] = [`${day}00:00:00.000500${end}`, `${day}00:00:00.000501${end}`];
    const made = A.parse({ v: low, w: high });
    assert.equal(A.dumpJson(A.check(made)), JSON.stringify({ v: low, w: high }));
    assert.deepEqual(issues(() => A.check({ v: made.v, w: made.v })), [["", "check"]]);
    assert.deepEqual(issues(() => A.check({ v: made.w, w: made.v })), [["", "check"]]);
  }
});

test("bytes are a copy, and a `Buffer` gives its own part", () => {
  const from = Buffer.from("xaby").subarray(1, 3);
  const { v } = types.BytesBox.parse({ v: from });
  assert.deepEqual(v, new Uint8Array([97, 98]));
  from[0] = 0;
  assert.equal(v[0], 97);
});

test("Duration", () => {
  for (const [text, micros, same] of [
    ["-2 00:00:03.000004", -172_803_000_004n, "-2 00:00:03.000004"],
    ["PT1H30M", 5_400_000_000n, "01:30:00"],
    ["-PT0.5S", -500_000n, "-00:00:00.500000"],
    ["00:00:00", 0n, "00:00:00"],
  ] as const) {
    const made = Duration.parse(text);
    assert.equal(made.micros, micros);
    assert.equal(String(made), same);
    assert.equal(JSON.stringify(made), `"${same}"`);
    assert.equal(types.DurationBox.parse({ v: String(made) }).v.micros, micros);
  }
  for (const text of ["", "PT", "PTS", "1:30", "00:60:00", "PT1H\n", "1 PT1H", "Pt1h"]) assert.throws(() => Duration.parse(text), RangeError);
  for (const text of ["pt1h", "PT1h"]) assert.equal(Duration.parse(text).micros, 3_600_000_000n);
  assert.throws(() => Duration.fromMicros(2n ** 63n), RangeError);
  assert.equal(Duration.fromMicros(-(2n ** 63n)).micros, -(2n ** 63n));
});
