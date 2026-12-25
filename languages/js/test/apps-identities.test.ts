/** `identities`, `makemigrations` and `migrate` on an empty database for the schemas with a `ContentType` field, through the command line.

In a project with `[apps]` the frozen identities are in the first file of the project history, and the models are in the files of the apps. */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { test, type TestContext } from "node:test";
import { DatabaseError, IntegrityError, Registry, connect, loads } from "../src/index.js";
import { DATABASE_URL } from "./helpers.js";

// `npx monorm` as a process of its own: src/cli.ts (Bun) or dist/src/cli.js (Node)
const CLI = [".js", ".ts"].map((ext) => fileURLToPath(new URL(`../src/cli${ext}`, import.meta.url))).find(existsSync)!;

const POST = 'model Post {\n id Int @id\n@@map("ai_posts")\n}\n';
const TAG = 'model Tag {\n id Int @id\n kind ContentType\n@@map("ai_tags")\n}\n';
const PHOTO = 'model Photo {\n id Int @id\n kind ContentType\n@@map("ai_photos")\n}\n';
// the project history runs first, then each app in the order of its label
const TWO_APPS = { "a/a.prisma": TAG, "b/b.prisma": POST };
const SHAPES: Record<string, Record<string, string>> = {
  single: { "schema.prisma": POST + TAG },
  "one app": { "a/a.prisma": POST + TAG },
  "two apps": TWO_APPS,
};

const NAME = `${new URL(DATABASE_URL).pathname.slice(1)}_node_apps_identities`;
const POSTGRES = Object.assign(new URL(DATABASE_URL), { pathname: `/${NAME}` }).href;

async function execute(url: string, sql: string): Promise<void> {
  const registry = new Registry();
  loads("model Unused { id Int @id }", { registry, database: { provider: url.startsWith("sqlite") ? "sqlite" : "postgresql" } });
  const db = await connect(url, { maxConnections: 1, default: false, registry });
  try {
    await db.execute(sql);
  } finally {
    await db.close();
  }
}

/** A project folder and an empty database. */
async function project(t: TestContext, provider: string) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "monorm-apps-identities-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const url = provider === "sqlite" ? `sqlite://${root}/x.db` : POSTGRES;
  if (provider === "postgresql") {
    const admin = await connect(DATABASE_URL, { maxConnections: 1, default: false, registry: new Registry() });
    try {
      if (!(await admin.fetchText(`SELECT 1 FROM pg_database WHERE datname = '${NAME}'`)).length) await admin.execute(`CREATE DATABASE "${NAME}"`);
    } finally {
      await admin.close();
    }
    await execute(url, "DROP SCHEMA public CASCADE; CREATE SCHEMA public");
  }
  const run = (...args: string[]) => {
    const done = spawnSync(process.execPath, [CLI, "--url", url, ...args], { cwd: root, encoding: "utf8", env: { ...process.env, MONORM_DATABASE_URL: "" } });
    return { status: done.status, output: done.stdout + done.stderr };
  };
  return {
    root,
    url,
    run,
    ok(...args: string[]) {
      const { status, output } = run(...args);
      assert.equal(status, 0, output);
      assert.doesNotMatch(output, /does not lower/);
    },
    write(files: Record<string, string>) {
      const apps = Object.keys(files).filter((name) => name.includes("/") && name.endsWith(".prisma"));
      const table = apps.length ? `[apps]\n${apps.map((name) => `${name[0]} = "${name}"\n`).join("")}` : "";
      writeFileSync(join(root, "monorm.toml"), `[database]\nprovider = "${provider}"\n${table}`);
      for (const [name, text] of Object.entries(files)) {
        mkdirSync(dirname(join(root, name)), { recursive: true });
        writeFileSync(join(root, name), text);
      }
    },
    history(): Record<string, string> {
      const names = readdirSync(root, { recursive: true, encoding: "utf8" }).filter((name) => /(^|\/)0[^/]*\.json$/.test(name)).sort();
      return Object.fromEntries(names.map((name) => [name, readFileSync(join(root, name), "utf8")]));
    },
  };
}

for (const provider of ["sqlite", "postgresql"]) {
  for (const [shape, files] of Object.entries(SHAPES)) {
    // case: apps_identities::the_first_migration_with_a_content_type_runs_on_an_empty_database
    test(`the first migration with a ContentType runs on an empty database (${shape}, ${provider})`, async (t) => {
      const p = await project(t, provider);
      p.write(files);
      for (const command of ["identities", "makemigrations", "migrate"]) p.ok(command);
      const made = p.history();
      // an applied history stays as it is: no new file, no SQL and no difference
      p.ok("makemigrations", "--check");
      p.ok("migrate");
      p.ok("drift");
      assert.deepEqual(p.history(), made);
      await execute(p.url, "INSERT INTO ai_tags (id, kind) VALUES (1, 2)");
      await assert.rejects(execute(p.url, "INSERT INTO ai_tags (id, kind) VALUES (2, 99)"), IntegrityError);
      p.ok("rollback", "--to", "zero", "--allow-destructive");
      await assert.rejects(execute(p.url, "SELECT id FROM ai_tags"), DatabaseError);
      p.ok("migrate");
      p.ok("makemigrations", "--check");
      await execute(p.url, "INSERT INTO ai_tags (id, kind) VALUES (1, 1)");
    });
  }

  // case: apps_identities::a_later_migration_adds_a_model_to_the_identities
  test(`a later migration adds a model to the identities (${provider})`, async (t) => {
    const p = await project(t, provider);
    p.write(TWO_APPS);
    for (const command of ["identities", "makemigrations", "migrate"]) p.ok(command);
    const first = p.history();
    p.write({ ...TWO_APPS, "b/b.prisma": POST + PHOTO });
    for (const command of ["identities", "makemigrations", "migrate"]) p.ok(command);
    const files = p.history();
    assert.ok(Object.keys(files).length > Object.keys(first).length);
    for (const [name, text] of Object.entries(first)) assert.equal(files[name], text);
    p.ok("makemigrations", "--check");
    p.ok("drift");
    await execute(p.url, "INSERT INTO ai_photos (id, kind) VALUES (1, 3)");
    await execute(p.url, "INSERT INTO ai_tags (id, kind) VALUES (1, 3)");
    // no row can keep the value that the rollback takes away
    await execute(p.url, "DELETE FROM ai_tags");
    // the whole history runs on an empty database too
    p.ok("rollback", "--to", "zero", "--allow-destructive");
    p.ok("migrate");
    p.ok("drift");
    await execute(p.url, "INSERT INTO ai_tags (id, kind) VALUES (1, 3)");
  });

  // case: apps_identities::a_changed_table_keeps_the_new_identities
  test(`a changed table keeps the new identities (${provider})`, async (t) => {
    const p = await project(t, provider);
    const tag = (note: string) => TAG.replace("@@map", `note ${note}\n@@map`);
    p.write({ "a/a.prisma": tag("Int?"), "b/b.prisma": POST });
    for (const command of ["identities", "makemigrations", "migrate"]) p.ok(command);
    // SQLite builds a changed table again: before, in and after the run that adds an identity
    for (const [note, more, kind] of [["Int @default(0)", "", 2], ["Int?", PHOTO, 3], ["Int @default(0)", PHOTO, 3]] as const) {
      p.write({ "a/a.prisma": tag(note), "b/b.prisma": POST + more });
      for (const command of ["identities", "makemigrations", "migrate", "drift"]) p.ok(command);
      p.ok("makemigrations", "--check");
      await execute(p.url, `INSERT INTO ai_tags (id, kind) VALUES (1, ${kind})`);
      await execute(p.url, "DELETE FROM ai_tags");
    }
    p.ok("rollback", "--to", "zero", "--allow-destructive");
    p.ok("migrate");
    p.ok("drift");
  });

  for (const cycle of [false, true]) {
    // case: apps_identities::a_changed_enum_of_an_app_reaches_the_tables_of_another_app
    test(`a changed enum of an app reaches the tables of another app (${cycle ? "cycle" : "no cycle"}, ${provider})`, async (t) => {
      const p = await project(t, provider);
      const files = (values: string, owner: string, note: string, more: string) => ({
        "a/a.prisma": `enum Level {\n${values}\n}\nmodel Owner {\n id Int @id\n${owner}@@map("ai_owners")\n}\n`,
        "b/b.prisma":
          `model Item {\n id Int @id\n level a.Level\n note ${note}\n@@map("ai_items")\n}\n` +
          `model Fixed {\n id Int @id\n level a.Level\n@@map("ai_fixed")\n}\n${more}`,
      });
      p.write(files(" Low", "", "Int?", ""));
      p.ok("makemigrations");
      p.ok("migrate");
      // the changed table of b needs the new enum of a, and in a cycle a also needs the new model of b
      const owner = cycle ? " part_id Int?\n part b.Part? @relation(fields: [part_id], references: [id])\n" : "";
      const part = cycle ? 'model Part {\n id Int @id\n@@map("ai_parts")\n}\n' : "";
      p.write(files(" Low\n High", owner, "Int @default(0)", part));
      for (const command of ["makemigrations", "migrate", "drift"]) p.ok(command);
      p.ok("makemigrations", "--check");
      for (const table of ["ai_items", "ai_fixed"]) {
        await execute(p.url, `INSERT INTO ${table} (id, level) VALUES (1, 'High')`);
        await execute(p.url, `DELETE FROM ${table}`);
      }
      p.ok("rollback", "--to", "zero", "--allow-destructive");
      p.ok("migrate");
      p.ok("drift");
    });
  }

  // case: apps_identities::a_file_keeps_the_table_changes_that_it_does_not_know
  test(`a file keeps the table changes that it does not know (${provider})`, async (t) => {
    const p = await project(t, provider);
    const sqlite = provider === "sqlite";
    // triggers on tables that do not change: one names a table that SQLite builds again, one a view that drops for that time
    const trigger = sqlite ? ' @@trigger(post, when: after, operation: insert, func: "INSERT INTO ai_posts (id) VALUES (NEW.id)")\n' : "";
    const count = sqlite ? ' @@trigger(count, when: after, operation: insert, func: "UPDATE ai_notes SET n = (SELECT count(*) FROM ai_ids) WHERE id = NEW.id")\n' : "";
    const audit = `model Audit {\n id Int @id\n${trigger}@@map("ai_audits")\n}\n`;
    const note = `model Note {\n id Int @id\n n Int?\n${count}@@map("ai_notes")\n}\nview PostId {\n id Int @id\n@@map("ai_ids")\n}\n`;
    const files = (extra: string, size: string) => ({
      "a/a.prisma": `model Tag {\n id Int @id\n${extra}@@map("ai_tags")\n}\n`,
      "b/b.prisma": `model Post {\n id Int @id\n tag_id Int?\n tag a.Tag? @relation(fields: [tag_id], references: [id])\n${size}@@map("ai_posts")\n}\n${audit}${note}`,
      [`b/views/${sqlite ? "main" : "public"}/PostId.sql`]: "SELECT id FROM ai_posts",
    });
    p.write(files("", ""));
    // the trigger is SQL for one database, so `makemigrations` warns about the other one
    assert.equal(p.run("makemigrations").status, 0);
    p.ok("migrate");
    // the new file of b depends on the first file of a, not on the file that adds the column
    p.write(files(" extra Int?\n", " size Int @default(0)\n"));
    assert.equal(p.run("makemigrations").status, 0);
    p.ok("migrate");
    p.ok("drift");
    await execute(p.url, "INSERT INTO ai_tags (id, extra) VALUES (1, 7)");
    await execute(p.url, "INSERT INTO ai_posts (id, tag_id) VALUES (1, 1)");
    await assert.rejects(execute(p.url, "INSERT INTO ai_posts (id, tag_id) VALUES (2, 9)"), IntegrityError);
    if (sqlite) {
      await execute(p.url, "INSERT INTO ai_audits (id) VALUES (3)");
      await assert.rejects(execute(p.url, "INSERT INTO ai_posts (id) VALUES (3)"), IntegrityError);
      await execute(p.url, "INSERT INTO ai_notes (id) VALUES (2)");
      await assert.rejects(execute(p.url, "INSERT INTO ai_notes (id) SELECT n FROM ai_notes WHERE n = 2"), IntegrityError);
    }
    p.ok("rollback", "--to", "zero", "--allow-destructive");
    p.ok("migrate");
    p.ok("drift");
  });

  // case: apps_identities::a_table_copy_stops_when_the_columns_differ_from_the_state
  test("a table copy stops when the columns differ from the state", { skip: provider !== "sqlite" }, async (t) => {
    const p = await project(t, provider);
    const files = (note: string) => ({ "a/a.prisma": `model Tag {\n id Int @id\n extra String?\n${note}@@map("ai_tags")\n}\n` });
    p.write(files(""));
    p.ok("makemigrations");
    p.ok("migrate");
    // release 0.1.7 built the table again without a column that another file had added
    await execute(p.url, "INSERT INTO ai_tags (id, extra) VALUES (1, 'x'), (2, 'y')");
    await execute(p.url, "ALTER TABLE ai_tags DROP COLUMN extra");
    const drift = p.run("drift");
    assert.notEqual(drift.status, 0, drift.output);
    assert.match(drift.output, /extra/);
    p.write(files(" note String?\n"));
    p.ok("makemigrations");
    const lost = p.run("migrate");
    const repair = 'ALTER TABLE "ai_tags" ADD COLUMN "extra" TEXT';
    assert.notEqual(lost.status, 0, lost.output);
    assert.ok(lost.output.includes(`table ai_tags has no column extra, add it again: ${repair}`), lost.output);
    await execute(p.url, repair);
    await execute(p.url, "ALTER TABLE ai_tags ADD COLUMN mine TEXT");
    const added = p.run("migrate");
    assert.notEqual(added.status, 0, added.output);
    assert.ok(added.output.includes("monorm_unmanaged_column in table ai_tags"), added.output);
    await execute(p.url, "ALTER TABLE ai_tags DROP COLUMN mine");
    p.ok("migrate");
    p.ok("drift");
    // both rows are there, and no copy wrote the name of the column as its value
    await execute(p.url, "CREATE TABLE ai_empty (n INTEGER CHECK (n = 2))");
    await execute(p.url, "INSERT INTO ai_empty SELECT count(*) FROM ai_tags WHERE extra IS NULL");
  });

  // case: apps_identities::files_without_a_dependency_on_the_enum_users_give_the_same_tables
  test(`files without a dependency on the enum users give the same tables (${provider})`, async (t) => {
    const p = await project(t, provider);
    const files = (values: string, kind: string) => ({
      "a/a.prisma": `enum Level {\n${values}\n}\n`,
      "b/b.prisma": `model Item {\n id Int @id\n level a.Level\n@@map("ai_items")\n}\nmodel Log {\n id Int @id\n${kind}@@map("ai_logs")\n}\n`,
    });
    p.write(files(" Low", ""));
    p.ok("makemigrations");
    p.write(files(" Low\n High", " level a.Level @default(High)\n"));
    p.ok("makemigrations");
    // an older version wrote no dependency from the enum change to the table of b
    const folder = join(p.root, "a/migrations");
    const file = join(folder, readdirSync(folder).find((name) => /^0002.*\.json$/.test(name))!);
    const { dependencies, ...content } = JSON.parse(readFileSync(file, "utf8")) as { dependencies: string[] };
    assert.deepEqual(dependencies, ["b/0001_initial"]);
    writeFileSync(file, JSON.stringify(content));
    for (const command of [["migrate"], ["drift"], ["makemigrations", "--check"], ["rollback", "--to", "zero", "--allow-destructive"], ["migrate"], ["drift"]]) p.ok(...command);
    await execute(p.url, "INSERT INTO ai_items (id, level) VALUES (1, 'High')");
  });

  for (const together of [false, true]) {
    // case: apps_identities::a_changed_enum_and_the_changes_of_other_apps_all_stay
    test(`a changed enum and the changes of other apps all stay (${together ? "one run" : "two runs"}, ${provider})`, async (t) => {
      const p = await project(t, provider);
      const files = (member: string, other: string, kind: string, more: string) => ({
        "a/a.prisma": `enum Ea {\n open\n done\n${member}@@storage(text)\n}\n`,
        "b/b.prisma": `model Jb {\n id Int @id\n kind a.Ea\n${other}@@map("ai_jb")\n}\n${more}`,
        "c/c.prisma": `model Jc {\n id Int @id\n${kind}@@map("ai_jc")\n}\n`,
      });
      const [late, other, kind] = [" late\n", " other a.Ea?\n", " k a.Ea?\n"];
      const more = 'model Kb {\n id Int @id\n@@map("ai_kb")\n}\n';
      const changes = together ? [files(late, other, kind, "")] : [files(late, "", "", ""), files(late, "", "", more)];
      for (const change of [files("", "", "", ""), ...changes]) {
        p.write(change);
        for (const command of ["makemigrations", "migrate", "drift"]) p.ok(command);
      }
      const values = together ? "INSERT INTO ai_jb (id, kind, other) VALUES (1, 'late', 'late')" : "INSERT INTO ai_jb (id, kind) VALUES (1, 'late')";
      await execute(p.url, values);
      if (together) await execute(p.url, "INSERT INTO ai_jc (id, k) VALUES (1, 'late')");
      await execute(p.url, "DELETE FROM ai_jb");
      await execute(p.url, "DELETE FROM ai_jc");
      // the same files on an empty database
      p.ok("rollback", "--to", "zero", "--allow-destructive");
      p.ok("migrate");
      p.ok("drift");
      await execute(p.url, values);
    });
  }

  // case: apps_identities::a_history_that_ends_with_stale_identities_is_refused
  test(`a history that ends with stale identities is refused (${provider})`, async (t) => {
    const p = await project(t, provider);
    p.write(TWO_APPS);
    p.ok("identities");
    p.ok("makemigrations");
    // the identities name b.Post, and no file creates it
    const file = join(p.root, "b/migrations/0001_initial.json");
    const content = JSON.parse(readFileSync(file, "utf8")) as { operations: object[] };
    content.operations = content.operations.filter((op) => !("create_model" in op));
    writeFileSync(file, JSON.stringify(content));
    // a target before the end is refused too: the files after it cannot repair the identities
    for (const target of [[], ["project/0001_initial"]]) {
      const { status, output } = p.run("migrate", ...target);
      assert.equal(status, 1, output);
      assert.match(output, /stale identity manifest/);
      await assert.rejects(execute(p.url, "SELECT id FROM ai_tags"), DatabaseError);
    }
  });

  // case: apps_identities::a_target_between_the_identities_and_the_models_is_applied
  test(`a target between the identities and the models is applied (${provider})`, async (t) => {
    const p = await project(t, provider);
    p.write(TWO_APPS);
    p.ok("identities");
    p.ok("makemigrations");
    p.ok("migrate", "project/0001_initial");
    p.ok("migrate");
    p.ok("drift");
    await execute(p.url, "INSERT INTO ai_tags (id, kind) VALUES (1, 1)");
  });
}
