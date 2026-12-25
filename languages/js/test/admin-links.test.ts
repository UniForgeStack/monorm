/** Admin read-only links: a generic relation and its reverse show as links to the related rows, through `admin.testClient`, on SQLite. */
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

import { Admin, type AdminResponse } from "../src/admin.js";
import { main as cli } from "../src/cli.js";
import { connect, load, Registry } from "../src/index.js";
import { hasExtension } from "./artifact-caps.js";
import { scratch as scratchDir } from "./scratch.js";

const SU = { key: 1, is_superuser: true };
const API = "/admin/api";
const scratch = scratchDir("node-admin-links-");

const SCHEMA = `model GPost {
  id   Int    @id @default(autoincrement())
  name String
  tags GTag[] @generic.reverse
  @@map("gl_posts")
}

model GPhoto {
  id   Int    @id @default(autoincrement())
  name String
  @@map("gl_photos")
}

type GTaggable = GPost | GPhoto

model GTag {
  id     Int        @id @default(autoincrement())
  name   String
  target GTaggable? @generic.relation
  @@map("gl_tags")
}
`;

type Loose = any;
const items = (reply: AdminResponse): [string, string][] => reply.json().items.map((i: Loose) => [i.resource, i.label]);

async function world(run: (client: Loose) => Promise<void>): Promise<void> {
  const dir = mkdtempSync(join(scratch, "links-"));
  writeFileSync(join(dir, "schema.prisma"), SCHEMA);
  writeFileSync(join(dir, "monorm.toml"), '[database]\nprovider = "sqlite"\n\n[apps]\nmain = "schema.prisma"\n');
  const before = process.cwd();
  process.chdir(dir);
  const registry = new Registry();
  let models: Record<string, Loose>;
  try {
    assert.equal(await cli(["identities"]), 0);
    const all = load(join(dir, "monorm.toml"), { registry }) as unknown as Record<string, Loose>;
    models = Object.fromEntries(Object.entries(all).map(([k, v]) => [k.replace(/^main\./, ""), v]));
  } catch (e) {
    process.chdir(before);
    throw e;
  }
  const db = await connect("sqlite://:memory:", { registry, default: false });
  try {
    await db.createTables();
    const using = (name: string) => models[name].objects.using(db);
    await using("GPost").insertMany([{ name: "Hello" }, { name: "Other" }]);
    await using("GPhoto").insertMany([{ name: "Sunset" }]);
    const kind = registry.getEnum("ContentType");
    await using("GTag").insertMany([
      { name: "red", targetType: kind["main_GPost"], targetId: 1 },
      { name: "blue", targetType: kind["main_GPost"], targetId: 1 },
      { name: "warm", targetType: kind["main_GPhoto"], targetId: 1 },
      { name: "none" },
      { name: "gone", targetType: kind["main_GPost"], targetId: 9 },
    ]);
    const { GPost: post, GPhoto: photo, GTag: tag } = models;
    const site = new Admin(registry);
    site.register(post, { list: { columns: [post.name], order: [post.id] }, relations: { tags: {} } } as never);
    site.register(photo, { list: { columns: [photo.name], order: [photo.id] } } as never);
    site.register(tag, { list: { columns: [tag.name, tag.targetId, tag.targetType], order: [tag.id] }, relations: { target: {} } } as never);
    await run(site.testClient(db, { user: SU }));
  } finally {
    process.chdir(before);
    await db.dropTables();
    await db.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

const generic = hasExtension("monorm.generic");

// case: admin_links::a_union_link_leads_to_the_row_that_the_type_selects
test("a union link leads to the row that the type selects", { skip: !generic }, () => world(async (client) => {
  assert.deepEqual(items(await client.get(`${API}/links/main.GTag/1/target`)), [["main.GPost", "Hello"]]);
  assert.deepEqual(items(await client.get(`${API}/links/main.GTag/3/target`)), [["main.GPhoto", "Sunset"]]);
  for (const key of [4, 5]) assert.deepEqual(items(await client.get(`${API}/links/main.GTag/${key}/target`)), [], "no type, or a row that is gone, leaves no link");
  assert.equal((await client.get(`${API}/links/main.GTag/99/target`)).status, 404);
}));

// case: admin_links::a_conditioned_to_many_link_lists_the_rows_that_match
test("a conditioned to-many link lists the rows that match", { skip: !generic }, () => world(async (client) => {
  assert.deepEqual(items(await client.get(`${API}/links/main.GPost/1/tags`)), [["main.GTag", "red"], ["main.GTag", "blue"]]);
  assert.deepEqual(items(await client.get(`${API}/links/main.GPost/2/tags`)), []);
}));

// case: admin_links::a_link_has_no_picker_and_the_meta_names_it
test("a link has no picker and the meta names it", { skip: !generic }, () => world(async (client) => {
  assert.equal((await client.get(`${API}/autocomplete/main.GTag/target`)).status, 404);
  const meta = (await client.get(`${API}/site`)).json();
  const tag = meta.resources.find((r: Loose) => r.name === "main.GTag");
  assert.deepEqual(tag.linked, [{ name: "target", title: "Target", many: false }]);
  const column = tag.fields.find((c: Loose) => c.label === "target_id");
  assert.equal(column.title, "Related record ID");
  assert.equal(tag.fields.find((c: Loose) => c.label === "target_type").title, "Related model type");
  assert.deepEqual(column.ref_by, { column: "target_type", targets: { main_GPost: "main.GPost", main_GPhoto: "main.GPhoto" } });
}));
