/** JSON paths, containment and merge, and full-text search, on schemas loaded at runtime. */

import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { QueryError, Registry, connect, func, loads, param, type Database } from "../src/index.js";
import { DATABASE_URL } from "./helpers.js";

const SCHEMA = `
model Doc {
  id    BigInt @id @default(autoincrement())
  title String
  meta  Json
  @@map("expr_docs_js")
}
`;

const registry = new Registry();
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const Doc = loads(SCHEMA, { database: { provider: "postgresql" }, registry })["Doc"] as any;
let db: Database;
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const objects = () => Doc.objects.using(db) as any;
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const titles = async (q: any) => (await q.orderBy(Doc.id).all()).map((d: { title: string }) => d.title);

before(async () => {
  db = await connect(DATABASE_URL, { default: false, registry, maxConnections: 2 });
  await db.dropTables();
  await db.createTables();
  await objects().insertMany([
    { title: "a", meta: { kind: "post", n: 5, author: { name: "Ann" }, tags: ["x", "y"] } },
    { title: "b", meta: { kind: "page", n: 1, author: { name: "Bob" }, tags: ["y"] } },
    { title: "c", meta: { kind: "post", n: 9 } },
  ]);
});

after(async () => {
  await db.dropTables();
  await db.close();
});

test("JSON paths compare as JSON and as text", async () => {
  assert.deepEqual(await titles(objects().filter(Doc.meta.get("author", "name").eq("Ann"))), ["a"]);
  assert.deepEqual(await titles(objects().filter(Doc.meta.get("n").gt(3))), ["a", "c"]);
  assert.deepEqual(await titles(objects().filter(Doc.meta.get("tags", 0).asText().eq("y"))), ["b"]);
  assert.deepEqual(await titles(objects().filter(Doc.meta.get("author", "name").asText().startsWith("B"))), ["b"]);
  const rows = await objects().orderBy(Doc.id).select({ author: Doc.meta.get("author"), kind: Doc.meta.get("kind").asText() }).all();
  assert.deepEqual(rows, [{ author: { name: "Ann" }, kind: "post" }, { author: { name: "Bob" }, kind: "page" }, { author: null, kind: "post" }]);
  assert.deepEqual((await objects().orderBy(Doc.meta.get("n").desc()).all()).map((d: { title: string }) => d.title), ["c", "a", "b"]);
});

test("JSON containment and keys", async () => {
  assert.equal(await objects().filter(Doc.meta.jsonContains({ kind: "post" })).count(), 2);
  assert.equal(await objects().filter(Doc.meta.get("tags").jsonContains(["y"])).count(), 2);
  assert.deepEqual(await titles(objects().filter(Doc.meta.jsonContainedBy({ kind: "post", n: 9, x: 1 }))), ["c"]);
  assert.equal(await objects().filter(Doc.meta.hasKey("author")).count(), 2);
  assert.deepEqual(await titles(objects().filter(Doc.meta.hasKey("tags").not())), ["c"]);
});

test("JSON merge in an update", async () => {
  await objects().filter(Doc.title.eq("c")).update({ meta: Doc.meta.jsonMerge({ n: 10, seen: true }) });
  const doc = await objects().get(Doc.title.eq("c"));
  assert.deepEqual(doc.meta, { kind: "post", n: 10, seen: true });
});

test("JSON merge with a path on the right keeps the object", async () => {
  await objects().insertMany([{ title: "d", meta: { a: { x: 1 }, b: 2, k: "v" } }]);
  await objects().filter(Doc.title.eq("d")).update({ meta: Doc.meta.jsonMerge(Doc.meta.get("a")) });
  assert.deepEqual((await objects().get(Doc.title.eq("d"))).meta, { a: { x: 1 }, b: 2, k: "v", x: 1 });
  const rows = await objects().filter(Doc.title.eq("d")).select({ v: Doc.title.concat(Doc.meta.get("k").asText()) }).scalars();
  assert.deepEqual(rows, ["dv"]);
});

test("JSON merge with a column", async () => {
  await objects().insertMany([{ title: "e", meta: { kind: "post", n: 9 } }]);
  await objects().filter(Doc.title.eq("e")).update({ meta: Doc.meta.jsonMerge(Doc.meta) });
  assert.deepEqual((await objects().get(Doc.title.eq("e"))).meta, { kind: "post", n: 9 });
  await objects().filter(Doc.title.eq("e")).delete();
});

test("JSON methods refuse null", async () => {
  for (const call of ["jsonMerge", "jsonContains", "jsonContainedBy"]) {
    assert.throws(() => Doc.meta[call](null), TypeError);
  }
  assert.deepEqual((await objects().get(Doc.title.eq("c"))).meta, { kind: "post", n: 10, seen: true });
});

const KEYS_SCHEMA = `
model Doc {
  id    BigInt @id @default(autoincrement())
  title String
  meta  Json?
  @@map("expr_key_docs_js")
}
`;
const KEYS_DOCS: [string, unknown][] = [
  ["a", { kind: "post", n: 5, tags: ["x", "y"], author: { name: "Ann" } }],
  ["b", { kind: "page", n: 1, tags: ["y"] }],
  ["c", ["a", "b"]],
  ["d", "a"],
  ["e", 5],
  ["f", null],
  ["g", { a: null }],
  ["h", [{ a: 1, b: 2 }, { c: 3 }]],
  ["i", [1, [2, 3]]],
];

/** The key and containment tests run on PostgreSQL and on SQLite. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
async function onBothDatabases(body: (Keys: any, objects: any) => Promise<void>) {
  for (const url of [DATABASE_URL, "sqlite://:memory:"]) {
    const lite = url.startsWith("sqlite");
    const reg = new Registry();
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const Keys = loads(`${KEYS_SCHEMA}`, { database: { provider: lite ? "sqlite" : "postgresql" }, registry: reg })["Doc"] as any;
    const conn = await connect(url, { registry: reg, default: false, maxConnections: 2 });
    try {
      await conn.dropTables();
      await conn.createTables();
      const rows = Keys.objects.using(conn);
      await rows.insertMany(KEYS_DOCS.map(([title, meta]) => ({ title, meta })));
      await body(Keys, rows);
    } finally {
      await conn.dropTables();
      await conn.close();
    }
  }
}

test("JSON keys and containment give the same rows on both databases", async () => {
  await onBothDatabases(async (Keys, rows) => {
    const meta = Keys.meta;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const found = async (cond: any) => (await rows.filter(cond).orderBy(Keys.id).all()).map((d: { title: string }) => d.title);
    // `?`: an object matches a key, an array or a string matches an equal string.
    assert.deepEqual(await found(meta.hasKey("kind")), ["a", "b"]);
    assert.deepEqual(await found(meta.hasKey("a")), ["c", "d", "g"]);
    assert.deepEqual(await found(meta.hasKey("1")), []);
    // A NULL column is neither a match nor a non-match.
    assert.deepEqual(await found(meta.hasKey("kind").orNull().not()), ["c", "d", "e", "g", "h", "i"]);
    assert.deepEqual(await found(meta.hasKey("kind").andNotNull().not()), ["c", "d", "e", "f", "g", "h", "i"]);
    assert.deepEqual(await found(meta.hasKeys(["kind", "n"])), ["a", "b"]);
    assert.deepEqual(await found(meta.hasKeys(["kind", "author"])), ["a"]);
    assert.deepEqual(await found(meta.hasKeys(["a"])), ["c", "d", "g"]);
    assert.deepEqual(await found(meta.hasAnyKeys(["author", "n"])), ["a", "b"]);
    assert.deepEqual(await found(meta.hasAnyKeys(["a", "zzz"])), ["c", "d", "g"]);
    assert.deepEqual(await found(meta.hasAnyKeys([])), []);
    assert.equal((await found(meta.hasKeys([]))).length, KEYS_DOCS.length);
    // `@>`.
    assert.deepEqual(await found(meta.jsonContains({ kind: "post" })), ["a"]);
    assert.deepEqual(await found(meta.jsonContains({ author: { name: "Ann" } })), ["a"]);
    assert.deepEqual(await found(meta.jsonContains({ tags: ["y"] })), ["a", "b"]);
    assert.deepEqual(await found(meta.jsonContains({ tags: ["y", "y"] })), ["a", "b"]);
    assert.deepEqual(await found(meta.jsonContains({ n: "5" })), []);
    assert.deepEqual(await found(meta.jsonContains(["a"])), ["c"]);
    assert.deepEqual(await found(meta.jsonContains("a")), ["c", "d"]);
    assert.deepEqual(await found(meta.jsonContains(["b", "a", "a"])), ["c"]);
    assert.deepEqual(await found(meta.jsonContains(5)), ["e"]);
    assert.deepEqual(await found(meta.jsonContains({ a: null })), ["g"]);
    assert.deepEqual(await found(meta.jsonContains([{ a: 1 }, { c: 3 }])), ["h"]);
    assert.deepEqual(await found(meta.jsonContains([{ a: 1, c: 3 }])), []);
    assert.deepEqual(await found(meta.jsonContains([[2]])), ["i"]);
    assert.deepEqual(await found(meta.jsonContains([2])), []);
    assert.deepEqual(await found(meta.jsonContains({})), ["a", "b", "g"]);
    assert.deepEqual(await found(meta.jsonContains([])), ["c", "h", "i"]);
    // `<@`.
    assert.deepEqual(await found(meta.jsonContainedBy({ kind: "page", n: 1, tags: ["y", "z"], x: 0 })), ["b"]);
    assert.deepEqual(await found(meta.jsonContainedBy(["a", "b", "c"])), ["c", "d"]);
    assert.deepEqual(await found(meta.jsonContainedBy({ a: null, b: 1 })), ["g"]);
    assert.deepEqual(await found(meta.jsonContains({ kind: "post" }).orNull().not()), ["b", "c", "d", "e", "g", "h", "i"]);
    assert.deepEqual(await found(meta.jsonContains({ kind: "post" }).andNotNull().not()), ["b", "c", "d", "e", "f", "g", "h", "i"]);
  });
});

test("JSON keys and containment take a param()", async () => {
  await onBothDatabases(async (Keys, rows) => {
    const has = rows.filter(Keys.meta.hasKey("kind")).orderBy(Keys.id).prepare();
    assert.equal(await has.count(), 2);
    const contains = rows.filter(Keys.meta.jsonContains(param("v"))).prepare();
    assert.equal(await contains.count({ v: { kind: "post" } }), 1);
    assert.equal(await contains.count({ v: "a" }), 2);
    assert.equal(await contains.count({ v: ["a"] }), 1);
    assert.equal(await contains.count({ v: 5 }), 1);
    const contained = rows.filter(Keys.meta.jsonContainedBy(param("v"))).prepare();
    assert.equal(await contained.count({ v: ["a", "b"] }), 2);
  });
});

test("JSON key lists take a list of strings", () => {
  for (const call of ["hasKeys", "hasAnyKeys"]) {
    assert.throws(() => Doc.meta[call]("kind"), TypeError);
  }
});

test("JSON operators on SQLite are an error", async () => {
  const lite = new Registry();
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const Note = loads(`${SCHEMA}`, { database: { provider: "sqlite" }, registry: lite })["Doc"] as any;
  const sqlite = await connect("sqlite://:memory:", { registry: lite, default: false });
  try {
    await sqlite.createTables();
    // A path, a merge and a path as the left side of a containment test stay PostgreSQL only.
    for (const cond of [Note.meta.get("a").eq(1), Note.meta.get("a").jsonContains({ a: 1 }), Note.meta.get("a").hasKey("a")]) {
      await assert.rejects(Note.objects.using(sqlite).filter(cond).count(), (e: unknown) => e instanceof QueryError && /sqlite does not support/.test(String(e)));
    }
    await assert.rejects(Note.objects.using(sqlite).filter(Note.title.eq("x")).update({ meta: Note.meta.jsonMerge({ a: 1 }) }), (e: unknown) => e instanceof QueryError && /sqlite does not support/.test(String(e)));
  } finally {
    await sqlite.close();
  }
});

test("full-text search", async () => {
  const fts = new Registry();
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const Article = loads(`model Article {
  id   BigInt @id @default(autoincrement())
  body String
  @@index([sql("to_tsvector('english', body)")], type: Gin, name: "articles_js_body_search")
  @@map("expr_articles_js")
}`, { database: { provider: "postgresql" }, registry: fts })["Article"] as any;
  const pg = await connect(DATABASE_URL, { default: false, registry: fts, maxConnections: 1 });
  try {
    await pg.dropTables();
    await pg.createTables();
    const articles = Article.objects.using(pg);
    await articles.insertMany([{ body: "The quick brown fox jumps" }, { body: "A lazy dog sleeps" }, { body: "Dogs are running; the fox and the dog" }]);
    const vector = func.toTsvector("english", Article.body);
    assert.deepEqual(await articles.filter(vector.matches("running dogs")).select({ id: Article.id }).scalars(), [3n]);
    const query = func.websearchToTsquery("english", "fox -lazy");
    const found = await articles.filter(vector.matches(query)).orderBy(Article.id).select({ id: Article.id }).scalars();
    assert.deepEqual(found, [1n, 3n]);
    const rank = await articles.filter(Article.id.eq(3)).select({ r: func.tsRank(vector, func.toTsquery("english", "dog")) }).scalar();
    assert.ok(typeof rank === "number" && rank > 0);
  } finally {
    await pg.dropTables();
    await pg.close();
  }
});

test("JSON containment takes a param()", async () => {
  const byKind = objects().filter(Doc.meta.jsonContains(param("m"))).prepare();
  assert.equal(await byKind.count({ m: { kind: "post" } }), 2);
  assert.equal(await byKind.count({ m: { kind: "page" } }), 1);
  const within = objects().filter(Doc.meta.jsonContainedBy(param("m"))).prepare();
  assert.equal(await within.count({ m: { kind: "post", n: 10, seen: true, x: 1 } }), 1);
  for (const call of ["jsonContains", "jsonContainedBy"]) {
    assert.throws(() => Doc.meta[call](Doc.title), TypeError);
  }
});

test("a JSON index outside the 32-bit range is an error", async () => {
  assert.equal(await objects().filter(Doc.meta.get("tags", 2147483647).isNull()).count(), await objects().count());
  for (const index of [2 ** 31, 2 ** 40, -(2 ** 31) - 1]) {
    await assert.rejects(objects().filter(Doc.meta.get("tags", index).isNull()).count(), (e: unknown) => e instanceof QueryError && /JSON index/.test(String(e)));
  }
});

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Any = any;
async function withArticles(run: (articles: Any, Article: Any) => Promise<void>): Promise<void> {
  const fts = new Registry();
  const Article = loads(`model Article {
  id   BigInt @id @default(autoincrement())
  body String
  @@map("expr_articles_js2")
}`, { database: { provider: "postgresql" }, registry: fts })["Article"] as Any;
  const pg = await connect(DATABASE_URL, { default: false, registry: fts, maxConnections: 1 });
  try {
    await pg.dropTables();
    await pg.createTables();
    const articles = Article.objects.using(pg);
    await articles.insertMany([{ body: "The quick brown fox" }, { body: "A lazy dog sleeps" }, { body: "Dogs are running" }]);
    await run(articles, Article);
  } finally {
    await pg.dropTables();
    await pg.close();
  }
}

test("full-text search config names", () => {
  const fts = new Registry();
  const Article = loads(`model Article {
  id   BigInt @id @default(autoincrement())
  body String
  @@map("expr_articles_js2")
}`, { database: { provider: "postgresql" }, registry: fts })["Article"] as Any;
  assert.ok(Article.objects.filter(func.toTsvector("español", Article.body).matches("x")).sql().includes("'español'::regconfig"));
  for (const name of ["a'b", "a b", "a.b.c", "1a", ""]) {
    assert.throws(() => Article.objects.filter(func.toTsvector(name, Article.body).matches("x")).sql(), (e: unknown) => e instanceof QueryError && /text search configuration/.test(String(e)));
  }
});

test("matches prepared param", () => withArticles(async (articles, Article) => {
  const found = articles.filter(func.toTsvector("english", Article.body).matches(param("q"))).orderBy(Article.id).prepare();
  assert.deepEqual((await found.all({ q: "dogs" })).map((a: { id: bigint }) => a.id), [2n, 3n]);
  assert.deepEqual((await found.all({ q: "fox" })).map((a: { id: bigint }) => a.id), [1n]);
}));

test("matches forms", () => withArticles(async (articles, Article) => {
  const ids = (q: Any) => q.select({ id: Article.id }).scalars();
  const vector = func.toTsvector("english", Article.body);
  assert.deepEqual(await ids(articles.filter(vector.matches(func.plaintoTsquery("english", "lazy dog")))), [2n]);
  // A vector that is not toTsvector(config, ...) is searched with the server's default config.
  const wrapped = func.coalesce(vector, func.toTsvector("english", ""));
  assert.deepEqual(await ids(articles.filter(wrapped.matches("fox"))), [1n]);
  assert.deepEqual(await ids(articles.filter(func.toTsvector(Article.body).matches("lazy"))), [2n]);
}));

test("CASE of plain strings takes the enum type of the column it is assigned to", async () => {
  const lite = new Registry();
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const Member = loads(`enum Level {\n  basic\n  admin\n}\nmodel Member {\n  id BigInt @id @default(autoincrement())\n  n Int\n  level Level @default(basic)\n  @@map("expr_members_js")\n}`, { database: { provider: "postgresql" }, registry: lite })["Member"] as any;
  const pg = await connect(DATABASE_URL, { default: false, registry: lite, maxConnections: 1 });
  try {
    await pg.dropTables();
    await pg.createTables();
    const members = Member.objects.using(pg);
    await members.insertMany([{ n: 1 }, { n: 9 }]);
    await members.all().update({ level: func.case([Member.n.gt(5), "admin"], { default: "basic" }) });
    assert.deepEqual(await members.orderBy(Member.id).select({ l: Member.level }).scalars(), ["basic", "admin"]);
    await members.all().update({ level: "basic" });
    assert.equal(await members.filter(Member.level.eq(func.case([Member.n.gt(5), "admin"], { default: "basic" }))).count(), 1);
  } finally {
    await pg.dropTables();
    await pg.close();
  }
});
