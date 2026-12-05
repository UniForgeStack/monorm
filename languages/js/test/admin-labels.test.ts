// Admin labels and help texts: `@label` and `@comment` reach the metadata, and `labels` of the register call wins.
import assert from "node:assert/strict";
import { test } from "node:test";

import { Admin, inline } from "../src/admin.js";
import { connect, loads, Registry } from "../src/index.js";

const PG_URL = process.env["ORM_TEST_DATABASE_URL"] ?? "postgres://postgres:postgres@localhost/orm_test";

// PostgreSQL: SQLite refuses `@comment`, and the metadata needs no table.
const SOURCE = `
model LbAuthor {
  id       Int         @id
  name     String      @label("Full name") @comment("As printed on the cover")
  pen      String?     @comment("Needs no label")
  comments LbComment[]
  @@label("Writer")
  @@comment("A person who writes comments")
}

model LbComment {
  id        Int       @id
  body      String    @label("Text")
  rank      Int       @label("Position")
  author_id Int?      @label("Written by")
  author    LbAuthor? @relation(fields: [author_id], references: [id])
}
`;

// Models are loose here: the columns are reached by name.
type Loose = any;

async function world(run: (w: { registry: Registry; db: Awaited<ReturnType<typeof connect>>; Author: Loose; Comment: Loose }) => Promise<void>, t: { skip: (why: string) => void }): Promise<void> {
  const registry = new Registry();
  const models = loads(SOURCE, { database: { provider: "postgres" }, registry }) as Record<string, Loose>;
  let db;
  try {
    db = await connect(PG_URL, { registry, default: false });
  } catch (e) {
    t.skip(`${PG_URL} not reachable: ${e}`);
    return;
  }
  try {
    await run({ registry, db, Author: models["LbAuthor"], Comment: models["LbComment"] });
  } finally {
    await db.close();
  }
}

const resources = async (client: { get: (uri: string) => Promise<{ json: () => any }> }) => {
  const body = (await client.get("/admin/api/resources")).json();
  return Object.fromEntries(body.resources.map((r: { name: string }) => [r.name.split(".").pop(), r])) as Record<string, any>;
};

test("a label and a comment reach the titles, the help texts and the description", (t) => world(async ({ registry, db, Author, Comment }) => {
  const site = new Admin(registry);
  site.register(Author, { list: { columns: [Author.name, Author.pen], order: [Author.id] } } as any);
  site.register(Comment, { list: { columns: [Comment.body, Comment.rank, Comment.authorId], order: [Comment.id], filters: [Comment.rank] } } as any);
  const r = await resources(site.testClient(db, { user: { key: 1, is_superuser: true } }));
  const author = r["LbAuthor"], comment = r["LbComment"];
  assert.deepEqual([author.title, author.description], ["Writer", "A person who writes comments"]);
  assert.deepEqual(author.columns.slice(0, 2).map((c: any) => [c.title, c.help]), [["Full name", "As printed on the cover"], ["Pen", "Needs no label"]]);
  assert.equal(comment.title, "Lb comment");
  assert.equal("description" in comment, false);
  assert.deepEqual(comment.columns.slice(0, 3).map((c: any) => c.title), ["Text", "Position", "Written by"]);
  assert.equal("help" in comment.columns[0], false);
  assert.equal(comment.filters[0].title, "Position");
}, t));

test("the labels of the register call beat the label of the schema", (t) => world(async ({ registry, db, Comment }) => {
  const site = new Admin(registry);
  site.register(Comment, { list: { columns: [Comment.body, Comment.rank], order: [Comment.id], filters: [Comment.rank], labels: { body: "Message", rank: "Order" } } } as any);
  const comment = (await resources(site.testClient(db, { user: { key: 1, is_superuser: true } })))["LbComment"];
  assert.deepEqual(comment.columns.slice(0, 2).map((c: any) => c.title), ["Message", "Order"]);
  assert.equal(comment.filters[0].title, "Order");
}, t));

const ENUM_SOURCE = `
enum LbJudgement {
  fair @map("f") @label("Fair play")
  foul @map("x") @comment("A foul")
  @@storage(text)
  @@label("Ruling")
}

enum LbRank {
  low  @value(1) @label("Low rank") @comment("The lowest")
  high @value(300)
  @@storage(int)
}

enum LbPlain {
  one
  two
  @@storage(text)
}

model LbMatch {
  id      Int         @id
  verdict LbJudgement
  rank    LbRank
  plain   LbPlain
}
`;

async function enumWorld(run: (w: { registry: Registry; db: Awaited<ReturnType<typeof connect>>; Match: Loose }) => Promise<void>, t: { skip: (why: string) => void }): Promise<void> {
  const registry = new Registry();
  const models = loads(ENUM_SOURCE, { database: { provider: "postgres" }, registry }) as Record<string, Loose>;
  let db;
  try {
    db = await connect(PG_URL, { registry, default: false });
  } catch (e) {
    t.skip(`${PG_URL} not reachable: ${e}`);
    return;
  }
  try {
    await run({ registry, db, Match: models["LbMatch"] });
  } finally {
    await db.close();
  }
}

test("a member label reaches the column and the filter by name and by stored value", (t) => enumWorld(async ({ registry, db, Match }) => {
  const site = new Admin(registry);
  site.register(Match, { list: { columns: [Match.verdict, Match.rank, Match.plain], order: [Match.id], filters: [Match.verdict, Match.rank, Match.plain] } } as any);
  const match = (await resources(site.testClient(db, { user: { key: 1, is_superuser: true } })))["LbMatch"];
  const [verdict, rank, plain] = match.columns.slice(0, 3);
  assert.deepEqual(match.filters.map((f: any) => f.title), ["Ruling", "Rank", "Plain"], "the enum `@@label` titles its filter");
  assert.equal(verdict.title, "Verdict");
  assert.deepEqual(verdict.choice_titles, { fair: "Fair play", f: "Fair play" });
  assert.deepEqual(rank.choice_titles, { low: "Low rank" });
  assert.equal("choice_titles" in plain, false);
  assert.deepEqual(verdict.choices, ["fair", "foul"]);
  assert.deepEqual(match.fields.find((c: any) => c.label === "verdict").choice_titles, verdict.choice_titles);
  assert.deepEqual(match.filters[0].choice_titles, { fair: "Fair play", f: "Fair play" });
  assert.deepEqual(match.filters[1].choice_titles, { low: "Low rank" });
  assert.equal("choice_titles" in match.filters[2], false);
  assert.deepEqual(verdict.choice_help, { foul: "A foul", x: "A foul" });
  assert.deepEqual(rank.choice_help, { low: "The lowest" });
  assert.equal("choice_help" in plain, false);
  assert.deepEqual(match.filters[0].choice_help, verdict.choice_help);
  assert.equal("choice_help" in match.filters[2], false);
}, t));

const MORE_SOURCE = `
app settings {
  title = "Publishing"
}
type LbAddress {
  city String @label("City")
  zip String
  @@label("Postal address")
}
model LbWriter {
  id Int @id
  home LbAddress @label("Home")
  books LbBook[] @label("Published books")
  @@label("Writer")
  @@history.track
  @@soft_delete.deleted_at
  @@timestamps.updated_at
  @@locking.version
}
model LbBook {
  id Int @id
  author_id Int
  author LbWriter @relation(fields: [author_id], references: [id]) @label("Written by")
  tenant_id Int
  cover Json? @storage.file(storage: "covers")
  back_cover Json? @storage.file(storage: "covers") @label("Rear")
  @@scope.by(tenant: tenant_id)
}
`;

test("nested, relation, app and extension labels reach the admin", async () => {
  const registry = new Registry();
  const models = loads(MORE_SOURCE, { database: { provider: "sqlite" }, registry }) as Record<string, Loose>;
  assert.deepEqual(registry.ir().app_titles, { "": "Publishing" });
  const db = await connect("sqlite://:memory:", { registry, default: false });
  try {
    for (const override of [false, true]) {
      const site = new Admin(registry);
      site.register(models["LbWriter"], {
        inlines: [inline(models["LbBook"])],
        list: { labels: override ? { books: "Works", deleted_at: "Archived at" } : {} },
      } as any);
      site.register(models["LbBook"], { list: { labels: override ? { author_id: "Writer" } : {} } } as any);
      site.register(models["LbWriterEvent"], {});
      const client = site.testClient(db, { user: { key: 1, is_superuser: true } });
      const body = (await client.get("/admin/api/resources")).json();
      assert.equal(body.nav[0].title, "Publishing");
      const r = Object.fromEntries(body.resources.map((item: any) => [item.name.split(".").pop(), item]));
      const writer = r["LbWriter"], book = r["LbBook"];
      const titles = (fields: any[]) => Object.fromEntries(fields.map((c) => [c.label, c.title]));
      const columns = titles(writer.columns), fields = titles(writer.fields);
      assert.equal(columns["home_city"], "Home › City");
      assert.equal(fields["home_city"], "Home › City");
      assert.equal(fields["home_zip"], "Home zip");
      assert.equal(columns["deleted_at"], override ? "Archived at" : "Deleted at");
      assert.equal(columns["updated_at"], "Updated at");
      assert.equal(columns["version"], "Version");
      assert.equal(writer.inlines[0].label, override ? "Works" : "Published books");
      const bookFields = titles(book.fields);
      assert.equal(bookFields["author_id"], override ? "Writer" : "Written by");
      // A field the user declares keeps its own name; an extension names only the fields it adds.
      assert.equal(bookFields["tenant_id"], "Tenant id");
      assert.equal(bookFields["cover"], "Cover");
      assert.equal(bookFields["back_cover"], "Rear");
      assert.equal(r["LbWriterEvent"].title, "Writer history");
    }
  } finally {
    await db.close();
  }
});
