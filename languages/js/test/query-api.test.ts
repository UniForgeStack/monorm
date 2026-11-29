/** Query-set API: query-set classes, bound relation loads on loaded instances, columns through to-one
 * `load()` paths, OR of query sets, single-row labels, column paths and model metadata. */

import assert from "node:assert/strict";
import { test } from "node:test";

import { ManyRelatedSet, NotLoaded, QueryError, QuerySet, RelatedSet, Registry, connect, getDatabase, loads, column, describe, of, useQuerySet, statementInspection, type ModelClass, type ModelSpec } from "../src/index.js";
import { Comment, Post, PostTag, Profile, Tag, User, type PostSpec, type TagSpec } from "./blog/models.js";
import { Decimal } from "../src/decimal.js";
import { DATABASE_URL, useDatabase } from "./helpers.js";

useDatabase();

class PostQueries extends QuerySet<PostSpec> {
  published(): this {
    return this.filter(Post.published.eq(true)) as this;
  }

  popular(views = 10): this {
    return this.filter(Post.views.gte(views)) as this;
  }
}

class TagQueries extends QuerySet<TagSpec> {
  named(prefix: string): this {
    return this.filter(Tag.name.startsWith(prefix)) as this;
  }
}

const posts = () => Post.objects as unknown as PostQueries;

async function seed() {
  const [alice, bob] = (await User.objects.insertMany([
    { email: "alice@example.com", name: "Alice" },
    { email: "bob@example.com", name: "Bob" },
  ]).returning()) as [User, User];
  const rows = await Post.objects.insertMany([
    { author: alice, title: "draft", body: "...", views: 50 },
    { author: alice, title: "hit", body: "...", published: true, views: 90 },
    { author: alice, title: "quiet", body: "...", published: true, views: 1 },
    { author: bob, title: "bob", body: "...", published: true, views: 70 },
  ]).returning();
  return { alice, bob, posts: rows };
}

// -- query-set classes ------------------------------------------------------------------------

test("custom methods chain with builder methods", async (t) => {
  useQuerySet(Post, () => PostQueries);
  useQuerySet(Tag, TagQueries);
  t.after(() => {
    useQuerySet(Post, QuerySet);
    useQuerySet(Tag, QuerySet);
  });
  const { alice } = await seed();
  const qs = (posts().published().filter(Post.authorId.eq(alice.id)) as unknown as PostQueries).popular(10);
  assert.ok(qs instanceof PostQueries);
  assert.deepEqual((await qs).map((p) => p.title), ["hit"]);
  assert.deepEqual((await (posts().orderBy("views") as unknown as PostQueries).popular(60).published()).map((p) => p.title), ["bob", "hit"]);
  assert.equal(await posts().published().count(), 3);
  assert.equal(Post.objects, Post.objects);
});

test("relation sets have the custom methods", async (t) => {
  useQuerySet(Post, () => PostQueries);
  useQuerySet(Tag, TagQueries);
  t.after(() => {
    useQuerySet(Post, QuerySet);
    useQuerySet(Tag, QuerySet);
  });
  const { alice, posts: rows } = await seed();
  const set = alice.posts as unknown as PostQueries;
  assert.ok(alice.posts instanceof RelatedSet && alice.posts instanceof PostQueries);
  assert.deepEqual((await (set.published().orderBy("views") as unknown as PostQueries)).map((p) => p.title), ["quiet", "hit"]);
  assert.deepEqual((await (alice.posts.filter(Post.views.gt(5)) as unknown as PostQueries).published()).map((p) => p.title), ["hit"]);
  const tags = await Tag.objects.insertMany([{ name: "python" }, { name: "rust" }]).returning();
  await rows[1]!.tags.add(...tags);
  assert.ok(rows[1]!.tags instanceof ManyRelatedSet);
  assert.deepEqual((await (rows[1]!.tags as unknown as TagQueries).named("py")).map((t) => t.name), ["python"]);
});

test("bound load query set uses custom methods", async (t) => {
  useQuerySet(Post, () => PostQueries);
  useQuerySet(Tag, TagQueries);
  t.after(() => {
    useQuerySet(Post, QuerySet);
    useQuerySet(Tag, QuerySet);
  });
  await seed();
  const users = await User.objects.orderBy("name").load((User.posts.objects as unknown as PostQueries).published() as never);
  assert.deepEqual(users.map((u) => (u.posts as unknown as { cached: { title: string }[] }).cached.map((p) => p.title)), [["hit", "quiet"], ["bob"]]);
});

test("a query-set class is checked", () => {
  assert.throws(() => useQuerySet(Post, Object as never), /extends QuerySet/);
  useQuerySet(Post, (() => Map) as never);
  try {
    assert.throws(() => Post.objects, /extends QuerySet/);
  } finally {
    useQuerySet(Post, QuerySet);
  }
  assert.equal(Post.objects.constructor, QuerySet);
});

// -- bound relation loads on loaded instances -------------------------------------------------------------

test("bound load onto loaded instances", async () => {
  const { posts: rows } = await seed();
  await Comment.objects.insertMany([{ post: rows[1]!, body: "a" }, { post: rows[1]!, body: "b" }]);
  const users = await User.objects.orderBy("id");
  await of(users).load(User.posts.comments, User.posts.objects.filter(Post.published.eq(true)).slice(0, 1).label("top"));
  type Loaded = { posts: { cached: { title: string; comments: { cached: { body: string }[] } }[] }; top: { title: string }[] };
  const loaded = users as unknown as Loaded[];
  assert.deepEqual(loaded[0]!.posts.cached.map((p) => p.title), ["draft", "hit", "quiet"]);
  assert.deepEqual(loaded[0]!.posts.cached[1]!.comments.cached.map((c) => c.body), ["a", "b"]);
  assert.deepEqual(loaded.map((u) => u.top.map((p) => p.title)), [["hit"], ["bob"]]);
});

test("bound load reads keys from the instances", async () => {
  const { posts: rows } = await seed();
  await Comment.objects.insertMany([{ post: rows[0]!, body: "a" }, { post: rows[3]!, body: "b" }]);
  const comments = await Comment.objects.orderBy("id");
  await Comment.objects.all().delete(); // the instances' own rows are not read again
  await of(comments).load(Comment.post.author);
  const loaded = comments as unknown as { post: { title: string; author: { name: string } } }[];
  assert.deepEqual(loaded.map((c) => [c.post.title, c.post.author.name]), [["draft", "Alice"], ["bob", "Bob"]]);
});

test("bound load to-one and many-to-many", async () => {
  const { posts: rows } = await seed();
  const tags = await Tag.objects.insertMany([{ name: "a" }, { name: "b" }]).returning();
  await rows[0]!.tags.add(...tags);
  const posts = await Post.objects.orderBy("id");
  // The equivalent load describes the batched many-to-many statement too.
  assert.deepStrictEqual(Post.objects.load(Post.author, Post.tags).inspect(), {
    statementCount: 2,
    hasBatching: true,
    statements: [statementInspection({ joinsCount: 1 }), statementInspection({ hasBatching: true, joinsCount: 1 })],
  });
  await of(posts).load(Post.author, Post.tags);
  assert.deepEqual(posts.map((p) => (p as unknown as { author: { name: string } }).author.name), ["Alice", "Alice", "Alice", "Bob"]);
  assert.deepEqual((posts[0]!.tags as unknown as { cached: { name: string }[] }).cached.map((t) => t.name), ["a", "b"]);
  assert.deepEqual((posts[1]!.tags as unknown as { cached: unknown[] }).cached, []);
});

test("monorm.prefetch is removed", async () => {
  assert.equal("prefetch" in (await import("../src/index.js")), false);
});

test("bound load checks its input", async () => {
  const { alice, posts: rows } = await seed();
  assert.throws(() => of([]), { name: "TypeError", message: /at least one object/ });
  await assert.rejects(async () => { await (of as (o: unknown[]) => { load(...i: unknown[]): unknown })([alice, rows[0]!]).load(User.posts); }, /one model/);
  await assert.rejects(async () => { await of([alice]).load(Post.author as never); }, /does not start at User|User has no relation/);
});

async function prefetchDatabases() {
  const registry = new Registry();
  const models = loads(`model Author {
  id Int @id @default(autoincrement())
  name String
  books Book[]
}
model Book {
  id Int @id @default(autoincrement())
  title String
  authorId Int
  author Author @relation(fields: [authorId], references: [id])
}
`, { database: { provider: "sqlite" }, registry });
  const Author = models["Author"] as any, Book = models["Book"] as any;
  const d1 = await connect("sqlite://:memory:", { registry, default: false });
  const d2 = await connect("sqlite://:memory:", { registry, default: false });
  const close = async () => { await d1.close(); await d2.close(); };
  try {
    for (const [db, name] of [[d1, "d1"], [d2, "d2"]] as const) {
      await db.createTables();
      const authors = await Author.objects.using(db).insertMany([{ name }, { name: "empty" }]).returning();
      await Book.objects.using(db).insert({ title: `B-${name}`, authorId: authors[0].id });
    }
    const a1 = await Author.objects.using(d1).orderBy("id").first();
    const [x, y] = await Author.objects.using(d2).orderBy("id");
    return { Author, d2, objs: [a1, y, x], close };
  } catch (error) {
    await close();
    throw error;
  }
}

test("bound load refuses instances from two databases", async () => {
  const { Author, objs, close } = await prefetchDatabases();
  try {
    await assert.rejects(async () => { await of(objs).load(Author.books); }, {
      name: "QueryError", message: "of() takes objects from one database; pass using() to read another",
    });
    for (const obj of objs) assert.throws(() => obj.books.cached, NotLoaded);
  } finally {
    await close();
  }
});

test("bound load with using reads that database", async () => {
  const { Author, d2, objs, close } = await prefetchDatabases();
  try {
    await of(objs).using(d2).load(Author.books);
    assert.deepEqual(objs.map((obj) => obj.books.cached.map((b: any) => b.title)), [["B-d2"], [], ["B-d2"]]);
  } finally {
    await close();
  }
});

test("bound load accepts instances from one database", async () => {
  const { Author, objs, close } = await prefetchDatabases();
  try {
    await of(objs.slice(1)).load(Author.books);
    assert.deepEqual(objs.slice(1).map((obj) => obj.books.cached.map((b: any) => b.title)), [[], ["B-d2"]]);
    const { alice, bob } = await seed();
    await of([alice, bob]).load(User.posts);
    const titles = (obj: User) => (obj.posts as unknown as { cached: Post[] }).cached.map((p) => p.title);
    assert.deepEqual(titles(alice), ["draft", "hit", "quiet"]);
    const explicit = await User.objects.using(getDatabase()).require().get(User.id.eq(alice.id));
    await of([bob, explicit]).load(User.posts);
    assert.deepEqual(titles(explicit), ["draft", "hit", "quiet"]);
  } finally {
    await close();
  }
});

// -- model metadata for factories -------------------------------------------------------------

test("describe gives fields, relations and unique keys", () => {
  const post = describe(Post);
  assert.equal(post.name, "Post");
  assert.deepEqual(post.primaryKey, ["id"]);
  const fields = new Map(post.fields.map((f) => [f.name, f]));
  assert.deepEqual(fields.get("title"), {
    name: "title", column: "title", type: "string", nullable: false, array: false, enum: null, maxLength: 200,
    primaryKey: false, unique: false, default: null, insert: true,
  });
  assert.equal(fields.get("authorId")!.column, "author_id");
  assert.equal(fields.get("id")!.default, "database");
  const relations = new Map(post.relations.map((r) => [r.name, r]));
  assert.equal(relations.get("author")!.kind, "belongsTo");
  assert.equal(relations.get("author")!.target, User);
  assert.deepEqual(relations.get("author")!.from, ["authorId"]);
  assert.deepEqual(relations.get("author")!.to, ["id"]);
  assert.equal(relations.get("tags")!.through, PostTag);
  assert.deepEqual(describe(PostTag).unique, [["id"], ["postId", "tagId"]]);
  assert.deepEqual(describe(User).unique, [["id"], ["email"]]);
  const profile = new Map(describe(Profile).fields.map((f) => [f.name, f]));
  assert.equal(profile.get("role")!.enum, "Role");
  assert.ok(profile.get("links")!.array);
});

let made = 0;
/** A factory built only on describe() and objects.insert(). */
async function make(model: ModelClass<ModelSpec>, values: Record<string, unknown> = {}): Promise<Record<string, unknown>> {
  const info = describe(model);
  made += 1;
  for (const rel of info.relations) {
    if (rel.kind === "belongsTo" && !rel.nullable && !(rel.name in values) && !rel.from.some((f) => f in values)) {
      values[rel.name] = await make(rel.target);
    }
  }
  const linked = new Set(info.relations.filter((r) => r.name in values).flatMap((r) => r.from));
  for (const f of info.fields) {
    if (f.insert && f.default === null && !f.nullable && !(f.name in values) && !linked.has(f.name)) {
      values[f.name] = f.type === "string" || f.type === "text" ? `${f.name}-${made}` : f.type === "bool" ? false : made;
    }
  }
  return (await model.objects.insert(values as never)) as Record<string, unknown>;
}

test("a factory needs only describe and insert", async () => {
  const post = await make(Post);
  assert.match(post["title"] as string, /^title-/);
  assert.equal(post["views"], 0);
  const author = await User.objects.require().get(User.id.eq(post["authorId"] as bigint));
  assert.match(author.email, /^email-/);
  const link = await make(PostTag, { post });
  assert.equal(link["postId"], post["id"]);
});

// -- columns through to-one load() paths --------------------------------------------------------------

test("load() through a to-one path", async () => {
  const { posts: rows } = await seed();
  const qs = Comment.objects.load(Comment.body, Comment.post.title);
  assert.deepStrictEqual(qs.inspect(), { statementCount: 1, hasBatching: false, statements: [statementInspection({ joinsCount: 1 })] });
  const sql = qs.sql();
  assert.ok(sql.includes('"title"') && !sql.includes('"views"') && !sql.includes('"published"'));
  const comment = await Comment.objects.insert({ post: rows[1]!, body: "x" });
  const [c] = (await qs.filter(Comment.id.eq(comment.id))) as unknown as { body: string; createdAt: Date; post: { title: string; views: number; pk: unknown } }[];
  assert.equal(c!.body, "x");
  assert.equal(c!.post.title, "hit");
  assert.notEqual(c!.post.pk, null);
  assert.throws(() => c!.post.views, NotLoaded);
  assert.throws(() => c!.createdAt, NotLoaded);
});

test("load() a path column keeps the root whole", async () => {
  // Q2.5.4: only a column of the model itself makes it partial
  const { posts: rows } = await seed();
  await Comment.objects.insert({ post: rows[0]!, body: "x" });
  const query = Comment.objects.load(Comment.post.author.name);
  assert.deepStrictEqual(query.inspect(), { statementCount: 1, hasBatching: false, statements: [statementInspection({ joinsCount: 2 })] });
  const [d] = await query;
  assert.equal(d!.post.author.name, "Alice");
  assert.equal(d!.body, "x");
  assert.equal(d!.post.title, rows[0]!.title);
  assert.throws(() => (d!.post.author as unknown as { email: string }).email, NotLoaded);
  const [e] = await Comment.objects.load(Comment.id, Comment.post.author.name).filter(Comment.body.eq("x"));
  assert.throws(() => (e as unknown as { body: string }).body, NotLoaded);
  const [f] = await Comment.objects.load(Comment.post.author.name, Comment.post.author).filter(Comment.body.eq("x"));
  assert.equal(f!.post.author.email, "alice@example.com");
});

test("load() a column through a to-many path", async () => {
  await seed();
  const users = await User.objects.load(User.posts.title).orderBy(User.id);
  assert.deepEqual(users[0]!.posts.cached.map((p) => p.title).sort(), ["draft", "hit", "quiet"]);
  assert.throws(() => (users[0]!.posts.cached[0] as unknown as { views: number }).views, NotLoaded);
  assert.equal(users[0]!.name, "Alice");
});

// -- or(), label one, column() ---------------------------------------------------------------

test("or() of query sets", async () => {
  await seed();
  const popular = Post.objects.orderBy("id").filter(Post.views.gte(80));
  const drafts = Post.objects.filter(Post.published.eq(false));
  assert.deepEqual((await popular.or(drafts)).map((p) => p.title), ["draft", "hit"]);
  assert.equal((await popular.or(Post.objects)).length, 4);
  assert.throws(() => popular.filter(Post.views.lt(100)).or(drafts), /one filter/);
  assert.throws(() => drafts.or(popular), /sets order/);
  assert.throws(() => popular.slice(0, 1).or(drafts), QueryError);
});

test("or() of a relation set ignores the loaded rows", async () => {
  await seed();
  const users = await User.objects.orderBy("id").load(User.posts.objects.filter(Post.published.eq(false)));
  const qs = users[0]!.posts.or(Post.objects.filter(Post.published.eq(true)));
  assert.deepEqual((await qs).map((p) => p.title).sort(), ["bob", "draft", "hit", "quiet"]);
});

test("or() of a relation set is a plain query set", async () => {
  await seed();
  const users = await User.objects.orderBy("id").load(User.posts.objects.filter(Post.published.eq(false)));
  const qs = users[0]!.posts.or(Post.objects.filter(Post.published.eq(true)));
  assert.ok(!(qs instanceof RelatedSet));
  assert.equal(qs.constructor, QuerySet);
});

test("or() with a relation set on the right reads the database", async () => {
  await seed();
  const users = await User.objects.orderBy("id").load(User.posts.objects.filter(Post.published.eq(false)));
  assert.deepEqual((await Post.objects.filter(Post.published.eq(true)).or(users[0]!.posts)).map((p) => p.title).sort(), ["bob", "draft", "hit", "quiet"]);
});

test("or() of a many-to-many set ignores the loaded rows", async () => {
  const { posts: rows } = await seed();
  const tags = await Tag.objects.insertMany([{ name: "a" }, { name: "b" }, { name: "c" }]).returning();
  await rows[1]!.tags.add(...tags);
  const [post] = await Post.objects.filter(Post.id.eq(rows[1]!.id)).load(Post.tags.objects.filter(Tag.name.eq("a")));
  const qs = post!.tags.or(Tag.objects.filter(Tag.name.eq("c")));
  assert.ok(!(qs instanceof ManyRelatedSet));
  assert.deepEqual((await qs).map((t) => t.name).sort(), ["a", "b", "c"]);
});

test("or() of two filtered relation sets names the relation", async () => {
  const { alice } = await seed();
  assert.throws(() => alice.posts.filter(Post.views.gt(1)).or(alice.posts.filter(Post.views.lt(100))), /posts.*filter\(a\.or\(b\)\)/);
});

test("or() keeps the custom query-set class", async (t) => {
  useQuerySet(Post, () => PostQueries);
  t.after(() => useQuerySet(Post, QuerySet));
  await seed();
  const users = await User.objects.orderBy("id").load(User.posts.objects.filter(Post.published.eq(false)));
  const qs = users[0]!.posts.or(Post.objects.filter(Post.published.eq(true))) as unknown as PostQueries;
  assert.ok(qs instanceof PostQueries && !(qs instanceof RelatedSet));
  assert.deepEqual((await qs.popular(60)).map((p) => p.title).sort(), ["bob", "hit"]);
});

test("a custom fetch() override runs on a relation set", async (t) => {
  let count = 0;
  class Hooked<M extends ModelSpec> extends QuerySet<M> {
    override async fetch(): Promise<M["row"][]> {
      count++;
      return super.fetch();
    }
  }
  useQuerySet(Post, Hooked as never);
  t.after(() => useQuerySet(Post, QuerySet));
  const { alice } = await seed();
  await Post.objects.all();
  assert.equal(count, 1);
  count = 0;
  await alice.posts.all();
  assert.equal(count, 1);
  await alice.posts.filter(Post.views.gt(0)).all();
  assert.equal(count, 2);
});

test("a custom getOrInsert() override runs on a relation set", async (t) => {
  let count = 0;
  class Hooked<M extends ModelSpec> extends QuerySet<M> {
    override getOrInsert(): ReturnType<QuerySet<M>["getOrInsert"]> {
      count++;
      return Promise.resolve([undefined as never, false]);
    }
  }
  useQuerySet(Post, Hooked as never);
  t.after(() => useQuerySet(Post, QuerySet));
  const { alice } = await seed();
  await alice.posts.getOrInsert({ title: "fresh", body: "..." });
  assert.equal(count, 1);
});

test("get() cannot be labeled for loading", () => {
  assert.throws(() => User.posts.objects.get().label("uniquePost"), { name: "TypeError", message: /get\(\) can't be loaded per parent; use \[0\]\.label\(name\)/ });
});

test("unlabeled one-row load suggests label()", () => {
  // @ts-expect-error a one-row load requires a label
  assert.throws(() => User.objects.load(User.posts.objects.at(0)), { name: "TypeError", message: /needs \.label\(name\)/ });
});

test("one-row labels keep the custom query-set class", (t) => {
  useQuerySet(Post, () => PostQueries);
  t.after(() => useQuerySet(Post, QuerySet));
  assert.ok(User.posts.objects.at(0).label("best") instanceof PostQueries);
});

test("bound load one stores a row or none", async () => {
  await seed();
  await User.objects.insert({ email: "carol@example.com", name: "Carol" });
  const query = User.objects.orderBy("id").load(
    User.posts.objects.orderBy("-views").at(0).label("best"),
    User.posts.objects.orderBy("-views").at(1).label("second"),
    User.posts.objects.orderBy("-views").at(-1).label("lastPost"),
  );
  const batched = statementInspection({ hasBatching: true, derivedUncorrelated: 1 });
  assert.deepStrictEqual(query.inspect(), { statementCount: 4, hasBatching: true, statements: [statementInspection(), batched, batched, batched] });
  let queries = 0;
  const off = getDatabase().onQuery(() => { queries++; });
  const users = await query;
  off();
  assert.equal(queries, 4);
  assert.deepEqual(users.map((u) => u.best?.title ?? null), ["hit", "bob", null]);
  assert.deepEqual(users.map((u) => u.second?.title ?? null), ["draft", null, null]);
  assert.deepEqual(users.map((u) => u.lastPost?.title ?? null), ["quiet", "bob", null]);
  // @ts-expect-error a one-row load requires a label
  assert.throws(() => User.objects.load(User.posts.objects.at(0)), { name: "TypeError", message: /needs \.label\(name\)/ });
  await assert.rejects(async () => { await User.posts.objects.at(0); }, TypeError);
  await assert.rejects(async () => { await Post.objects.load(Post.author.objects.at(0).label("writer")); }, (e: Error) => /to-many/.test(e.message) && !/to_attr/.test(e.message));
  assert.throws(() => User.objects.load(User.posts.objects.label("name")), QueryError);
  assert.throws(() => User.posts.objects.label("_x"), /identifier/);
});

test("column() from a dotted path", async () => {
  await seed();
  assert.equal(String(column(Comment, "post.author.name")), String(Comment.post.author.name));
  const names = await User.objects.filter((column(User, "posts.title") as typeof User.posts.title).startsWith("hi")).select({ name: User.name }).scalars();
  assert.deepEqual(names, ["Alice"]);
  assert.throws(() => column(Post, "nope.title"), /Post has no relation "nope"/);
  assert.throws(() => column(Post, "author.nope"), /User has no field "nope"/);
});

// -- mutation regressions --------------------------------------------------------------------

for (const key of ["db", "loads", "withoutDefaults"] as const) {
  test(`or() rejects right-side state (${key}) ${key}`, () => {
    const left = Post.objects.filter(Post.published.eq(true));
    // Isolate loads: public load() also sets derived state with independent guards.
    class LoadOnlyQueries extends QuerySet<PostSpec> {
      withLoads(): this { return this.clone({ loads: [Post.comments] }); }
    }
    const right = key === "db" ? Post.objects.using(getDatabase())
      : key === "loads" ? new LoadOnlyQueries(Post._meta).withLoads()
      : Post.objects.withoutDefaults();
    assert.throws(() => left.or(right), { name: "QueryError", message: new RegExp(`sets ${key}`) });
  });
}

for (const side of ["left", "right"] as const) {
  test(`or() rejects an offset without a limit (${side}) ${side}`, () => {
    const plain = Post.objects.filter(Post.published.eq(true));
    const sliced = plain.slice(1);
    assert.throws(() => side === "left" ? sliced.or(plain) : plain.or(sliced), {
      name: "QueryError", message: /sliced query set/,
    });
  });
}

test("or() rejects a different model", () => {
  assert.throws(() => Post.objects.or(User.objects as never), {
    name: "TypeError", message: /combines query sets of Post/,
  });
});

test("or() with an unfiltered left returns all rows", async () => {
  await seed();
  const qs = Post.objects.orderBy("title").or(Post.objects.filter(Post.published.eq(false)));
  assert.deepEqual((await qs).map((p) => p.title), ["bob", "draft", "hit", "quiet"]);
});

class InvalidRelatedQueries extends RelatedSet<PostSpec> {}
class InvalidManyRelatedQueries extends ManyRelatedSet<PostSpec> {}
for (const Invalid of [InvalidRelatedQueries, InvalidManyRelatedQueries]) {
  test(`query-set class rejects relation subclasses (${Invalid.name}) ${Invalid.name}`, (t) => {
    t.after(() => useQuerySet(Post, QuerySet));
    assert.throws(() => useQuerySet(Post, Invalid), { name: "TypeError", message: /extends QuerySet/ });
  });
}

test("column() rejects an unknown own field", () => {
  assert.throws(() => column(Post, "nope"), { name: "TypeError", message: /Post has no field "nope"/ });
});

test("describe marks a single primary key unique", () => {
  assert.equal(describe(Post).fields.find((f) => f.name === "id")!.unique, true);
  assert.equal(describe(Post).fields.find((f) => f.name === "body")!.unique, false);
});

test("describe reports a client default", () => {
  const registry = new Registry();
  const Item = loads(`model Item {
  id Int @id
  token String @client_default(uuid())
}`, { database: { provider: "postgres" }, registry })["Item"]!;
  const token = describe(Item).fields.find((f) => f.name === "token")!;
  assert.equal(token.default, "client");
  assert.equal(token.insert, true);
});

test("describe keeps an autoincrement field insertable", () => {
  const id = describe(Post).fields.find((f) => f.name === "id")!;
  assert.equal(id.default, "database");
  assert.equal(id.insert, true);
});

test("describe marks has-many relations nullable", () => {
  const posts = describe(User).relations.find((r) => r.name === "posts")!;
  assert.equal(posts.kind, "hasMany");
  assert.equal(posts.nullable, true);
  assert.equal(describe(Post).relations.find((r) => r.name === "author")!.nullable, false);
});

test("describe marks an optional belongs-to nullable", () => {
  assert.equal(describe(Comment).relations.find((r) => r.name === "author")!.nullable, true);
  assert.equal(describe(Comment).relations.find((r) => r.name === "post")!.nullable, false);
});

// -- twins of the Python query-api tests -----------------------------------------------------------

const DECIMAL_KEYS = `model DecParent {
  id Decimal @id @db.Decimal(10, 2)
  kids DecKid[]
  @@map("g6_dec_parents_js")
}
model DecKid {
  id Int @id @default(autoincrement())
  dec_id Decimal @db.Decimal(12, 4)
  dec DecParent @relation(fields: [dec_id], references: [id])
  @@map("g6_dec_kids_js")
}
`;

async function withDecimalKeys(body: (parent: any, kid: any, db: Awaited<ReturnType<typeof connect>>) => Promise<void>): Promise<void> {
  const registry = new Registry();
  const models = loads(DECIMAL_KEYS, { database: { provider: "postgres" }, registry });
  const db = await connect(DATABASE_URL, { registry, default: false });
  try {
    await db.dropTables();
    await db.createTables();
    const parent = models["DecParent"] as any, kid = models["DecKid"] as any;
    await parent.objects.using(db).insertMany([{ id: new Decimal("1.50") }, { id: new Decimal("2.00") }]);
    await kid.objects.using(db).insertMany([{ decId: new Decimal("1.50") }, { decId: new Decimal("1.50") }]);
    await body(parent, kid, db);
  } finally {
    await db.dropTables();
    await db.close();
  }
}

// case: query_api::bound_load_decimal_key_to_many
test("bound load decimal key to many", async () => {
  await withDecimalKeys(async (parent, _kid, db) => {
    const decs = await parent.objects.using(db).orderBy(parent.id);
    await of(decs).using(db).load(parent.kids);
    assert.deepEqual(decs.map((d: any) => d.kids.cached.length), [2, 0]); // the child column has scale 4
  });
});

// case: query_api::bound_load_decimal_key_to_one
test("bound load decimal key to one", async () => {
  await withDecimalKeys(async (_parent, kid, db) => {
    const kids = await kid.objects.using(db).orderBy(kid.id);
    await of(kids).using(db).load(kid.dec);
    assert.deepEqual(kids.map((k: any) => Number(k.dec.id.toString())), [1.5, 1.5]);
  });
});

for (const [klass, relation] of [["Post", "posts"], ["Tag", "tags"]] as const) {
  // case: query_api::changing_query_set_class_discards_cached_relation_class
  test(`changing the query-set class discards the cached relation class (${klass})`, async () => {
    class Before extends QuerySet<any> { marker() { return "before"; } }
    class After extends QuerySet<any> { marker() { return "after"; } }
    const model = klass === "Post" ? Post : Tag;
    const { alice, posts: rows } = await seed();
    const owner = (relation === "posts" ? alice : rows[0]!) as any;
    try {
      useQuerySet(model as never, Before as never);
      assert.equal(owner[relation].marker(), "before");
      useQuerySet(model as never, After as never);
      assert.equal(owner[relation].marker(), "after");
    } finally {
      useQuerySet(model as never, QuerySet);
    }
  });
}

// case: query_api::class_path_is_imported_on_first_use
test("a query-set class factory runs on first use", () => {
  let calls = 0;
  useQuerySet(Post, () => { calls += 1; return PostQueries; });
  try {
    assert.equal(calls, 0);
    assert.equal(Post.objects.constructor.name, "PostQueries");
    assert.equal(calls, 1);
    assert.equal(Post.objects, Post.objects); // the root query set replaces the lazy one
  } finally {
    useQuerySet(Post, QuerySet);
  }
  assert.equal(Post.objects.constructor, QuerySet);
});

// case: query_api::or_of_two_via_query_sets_raises_query_error
test("or() of two via query sets raises a query error", () => {
  const a = User.posts.objects.filter(Post.views.gt(1));
  const b = User.posts.objects.filter(Post.views.lt(100));
  assert.throws(() => a.or(b as never), (e: unknown) => e instanceof QueryError && /via/.test(e.message));
});
