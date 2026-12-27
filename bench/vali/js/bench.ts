/**
 * Time vali against Zod on the types of ../types.vali.prisma, on Node or Bun; `run.sh` builds and starts it.
 *
 *     node js/bench.ts [seconds] [file.json]
 *
 * Both libraries run one after the other in each round, and the minimum of the rounds counts.
 * Before a measurement the results are compared, and a difference stops the run.
 * It has no case with dates: vali gives strings or its own classes there, and Zod gives a `Date`, so the work is not equal.
 */
import { deepStrictEqual } from "node:assert";
import { writeFileSync } from "node:fs";
import { loadavg } from "node:os";
import { z } from "zod";
import * as types from "./build/vali-types.ts";

const [seconds = "30", out] = process.argv.slice(2);
const COUNT = 1000;
const ROUND = 1; // milliseconds

const ZAddress = z.object({ street: z.string().min(1).max(100), city: z.string(), zip: z.string().regex(/^[0-9]{5}$/) });
const ZUser = z.object({
  id: z.int().min(1),
  name: z.string().min(1).max(50),
  email: z.string().regex(/^[^@]+@[^@]+$/),
  score: z.number(),
  active: z.boolean(),
  note: z.string().nullable(),
  tags: z.array(z.string()),
  address: ZAddress,
});
const ZCat = z.object({ kind: z.literal("cat"), lives: z.int().min(0).max(9) });
const ZDog = z.object({ kind: z.literal("dog"), name: z.string().min(1).max(40) });
const ZOwner = z.object({ name: z.string(), pet: z.discriminatedUnion("kind", [ZCat, ZDog]) });
const ZSettings = z.object({
  name: z.string(),
  theme: z.string().default("light"),
  size: z.int().default(10),
  ratio: z.number().default(1.5),
  beta: z.boolean().default(false),
});
const ZArticle = z.object({ title: z.string(), body: z.string() });
const ZSpan = z.object({ start: z.int(), end: z.int() }).refine((span) => span.start < span.end);

// `dump` of vali checks the types and not the rules, and `z.encode` runs each check of its schema.
const TAddress = z.object({ street: z.string(), city: z.string(), zip: z.string() });
const TUser = z.object({
  id: z.int(),
  name: z.string(),
  email: z.string(),
  score: z.number(),
  active: z.boolean(),
  note: z.string().nullable(),
  tags: z.array(z.string()),
  address: TAddress,
});
const TCat = z.object({ kind: z.literal("cat"), lives: z.int() });
const TDog = z.object({ kind: z.literal("dog"), name: z.string() });
const TOwner = z.object({ name: z.string(), pet: z.discriminatedUnion("kind", [TCat, TDog]) });
const TSpan = z.object({ start: z.int(), end: z.int() });

type Row = Record<string, unknown>;
type Vali = { parse(value: unknown): unknown; parseJson(text: string): unknown; dump(value: unknown): unknown; dumpJson(value: unknown): string };
type Case = { name: string; item: Vali; items: Vali; zod: z.ZodType; types: z.ZodType; row: (i: number) => Row };
type Calls = { vali: () => unknown; zod: () => unknown };

const user = (i: number): Row => ({
  id: i + 1,
  name: `User ${i}`,
  email: `user${i}@example.com`,
  score: i * 1.37 + 0.5,
  active: i % 2 === 0,
  note: i % 3 ? null : "a note",
  tags: ["alpha", "beta", "gamma"],
  address: { street: `${i} Main Street`, city: "Springfield", zip: "12345" },
});
const cases = [
  { name: "users", item: types.User, items: types.Users, zod: ZUser, types: TUser, row: user },
  { name: "union", item: types.Owner, items: types.Owners, zod: ZOwner, types: TOwner, row: (i: number) => ({ name: `Owner ${i}`, pet: i % 2 ? { kind: "dog", name: `Dog ${i}` } : { kind: "cat", lives: i % 10 } }) },
  { name: "defaults", item: types.Settings, items: types.SettingsList, zod: ZSettings, types: ZSettings, row: (i: number) => ({ name: `Settings ${i}` }) },
  { name: "unknown key", item: types.User, items: types.Users, zod: ZUser, types: TUser, row: (i: number) => ({ ...user(i), extra: { a: [1, 2, 3], b: "text" } }) },
  { name: "long texts", item: types.Article, items: types.Articles, zod: ZArticle, types: ZArticle, row: (i: number) => ({ title: `Article ${i}`, body: `A sentence of article ${i}, with a "quote" and a caf\u00e9.\n`.repeat(40) }) },
  { name: "type check", item: types.Span, items: types.Spans, zod: ZSpan, types: TSpan, row: (i: number) => ({ start: i, end: i + 1 }) },
] as unknown as Case[];

/** The same data in plain objects, because the classes of the two libraries are not the same. */
const plain = (value: unknown): unknown => JSON.parse(typeof value === "string" ? value : JSON.stringify(value));

function measure(calls: Calls, budget: number): { vali: number; zod: number } {
  const names = ["vali", "zod"] as const;
  const counts = { vali: 0, zod: 0 };
  const best = { vali: Infinity, zod: Infinity };
  for (const name of names) {
    const call = calls[name];
    // The warm-up is long enough for the compiler of the engine.
    const end = performance.now() + budget / 5;
    let n = 0;
    while (performance.now() < end || n === 0) {
      call();
      n += 1;
    }
    counts[name] = Math.max(1, Math.round((n * ROUND) / (budget / 5)));
  }
  const end = performance.now() + (budget * 3) / 5;
  for (let round = 0; round < 5 || performance.now() < end; round += 1) {
    for (const name of names) {
      const call = calls[name];
      const start = performance.now();
      for (let i = 0; i < counts[name]; i += 1) call();
      best[name] = Math.min(best[name], ((performance.now() - start) / counts[name]) * 1000);
    }
  }
  return best;
}

const entries: { case: string; items: string; operation: string; calls: Calls }[] = [];
for (const { name, item, items, zod, types, row } of cases) {
  const rows = Array.from({ length: COUNT }, (_, i) => row(i));
  for (const [size, type, schema, typed, data] of [["1", item, zod, types, row(7)], [COUNT.toLocaleString("en"), items, z.array(zod), z.array(types), rows]] as const) {
    const text = JSON.stringify(data);
    const [ours, theirs] = [type.parseJson(text), schema.parse(JSON.parse(text))];
    const operations: Record<string, Calls> = {
      parseJson: { vali: () => type.parseJson(text), zod: () => schema.parse(JSON.parse(text)) },
      parse: { vali: () => type.parse(data), zod: () => schema.parse(data) },
      dumpJson: { vali: () => type.dumpJson(ours), zod: () => JSON.stringify(z.encode(typed, theirs)) },
      dump: { vali: () => type.dump(ours), zod: () => z.encode(typed, theirs) },
    };
    for (const [operation, calls] of Object.entries(operations)) {
      deepStrictEqual(plain(calls.vali()), plain(calls.zod()), `${name}, ${size}, ${operation}`);
      entries.push({ case: name, items: size, operation, calls });
    }
  }
}

const runtime = process.versions.bun ? `Bun ${process.versions.bun}` : `Node ${process.versions.node}`;
console.log(`| Case | Items | Operation | vali µs | Zod µs | vali / Zod |\n|---|---:|---|---:|---:|---:|`);
const rows = entries.map(({ calls, ...entry }) => {
  const best = measure(calls, (Number(seconds) * 1000) / entries.length);
  console.log(`| ${entry.case} | ${entry.items} | \`${entry.operation}\` | ${best.vali.toFixed(2)} | ${best.zod.toFixed(2)} | ${(best.vali / best.zod).toFixed(2)} |`);
  return { ...entry, microseconds: best };
});
if (out) writeFileSync(out, JSON.stringify({ versions: { runtime, zod: "4.6.7" }, load: loadavg(), rows }, null, 1) + "\n");
