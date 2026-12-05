"""Admin nested inlines: the page of an inline holds inlines, so a record shows a tree of rows. Build refusals, metadata, detail read and permissions, on PostgreSQL and SQLite."""

import os

import pytest

import monorm
from _settings import load_project
from monorm import admin

PG_URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")

SCHEMA = """
model NOffer {
  id    Int     @id @default(autoincrement())
  name  String  @db.VarChar(20)
  tiers NTier[]
  notes NNote[]
  @@map("n_offers")
}

model NTier {
  id       Int       @id @default(autoincrement())
  offer_id Int
  name     String    @db.VarChar(20)
  offer    NOffer    @relation(fields: [offer_id], references: [id], onDelete: Cascade)
  rewards  NReward[]
  clauses  NClause[]
  notes    NNote[]
  @@map("n_tiers")
}

model NReward {
  id      Int    @id @default(autoincrement())
  tier_id Int
  label   String @db.VarChar(20)
  tier    NTier  @relation(fields: [tier_id], references: [id], onDelete: Cascade)
  @@map("n_rewards")
}

model NClause {
  id         Int          @id @default(autoincrement())
  tier_id    Int
  name       String       @db.VarChar(20)
  tier       NTier        @relation(fields: [tier_id], references: [id], onDelete: Cascade)
  conditions NCondition[]
  @@map("n_clauses")
}

model NCondition {
  id        Int       @id @default(autoincrement())
  clause_id Int
  text      String    @db.VarChar(20)
  clause    NClause   @relation(fields: [clause_id], references: [id], onDelete: Cascade)
  remarks   NRemark[]
  @@map("n_conditions")
}

model NRemark {
  id           Int        @id @default(autoincrement())
  condition_id Int
  text         String     @db.VarChar(20)
  condition    NCondition @relation(fields: [condition_id], references: [id], onDelete: Cascade)
  @@map("n_remarks")
}

model NNote {
  id       Int     @id @default(autoincrement())
  offer_id Int?
  tier_id  Int?
  body     String  @db.VarChar(20)
  offer    NOffer? @relation(fields: [offer_id], references: [id], onDelete: Cascade)
  tier     NTier?  @relation(fields: [tier_id], references: [id], onDelete: Cascade)
  @@map("n_notes")
}

model NCategory {
  id        Int         @id @default(autoincrement())
  parent_id Int?
  name      String      @db.VarChar(20)
  parent    NCategory?  @relation("tree", fields: [parent_id], references: [id])
  children  NCategory[] @relation("tree")
  @@map("n_categories")
}
"""

SLOT_SCHEMA = """
model NHost {
  id    Int     @id @default(autoincrement())
  slots NSlot[]
  @@map("n_hosts")
}

model NSlot {
  id      Int    @id @default(autoincrement())
  host_id Int
  code    Int    @unique @generated(id * 2)
  host    NHost  @relation(fields: [host_id], references: [id])
  bays    NBay[]
  @@map("n_slots")
}

model NBay {
  id        Int   @id @default(autoincrement())
  slot_code Int
  slot      NSlot @relation(fields: [slot_code], references: [code])
  @@map("n_bays")
}
"""

OFFER = "/admin/api/resources/main.NOffer"
SU = {"key": 1, "is_superuser": True}


@pytest.fixture(params=["sqlite", "postgres"])
async def world(request, tmp_path):
    registry = monorm.Registry()
    models = load_project(tmp_path, request.param, SCHEMA, apps=("admin",), registry=registry)
    url = "sqlite://:memory:" if request.param == "sqlite" else PG_URL
    try:
        db = await monorm.connect(url, registry=registry, default=False)
    except monorm.DatabaseError as e:
        pytest.skip(f"{url} not reachable: {e}")
    await db.drop_tables()
    await db.create_tables()
    await models["NOffer"].objects.using(db).insert_many([{"name": "Spring"}, {"name": "Other"}])
    await models["NTier"].objects.using(db).insert_many([{"offer_id": 1, "name": "Bronze"}, {"offer_id": 1, "name": "Silver"}, {"offer_id": 2, "name": "Gold"}])
    await models["NReward"].objects.using(db).insert_many(
        [{"tier_id": 1, "label": "r1"}, {"tier_id": 1, "label": "r2"}, {"tier_id": 1, "label": "r3"}, {"tier_id": 2, "label": "r4"}, {"tier_id": 3, "label": "r5"}]
    )
    await models["NClause"].objects.using(db).insert_many([{"tier_id": 1, "name": "c1"}, {"tier_id": 2, "name": "c2"}])
    await models["NCondition"].objects.using(db).insert_many([{"clause_id": 1, "text": "x1"}, {"clause_id": 1, "text": "x2"}, {"clause_id": 2, "text": "x3"}])
    await models["NNote"].objects.using(db).insert_many(
        [{"offer_id": 1, "body": "on-offer"}, {"tier_id": 1, "body": "t1a"}, {"tier_id": 1, "body": "t1b"}, {"tier_id": 2, "body": "t2a"}]
    )
    yield registry, db, models
    await db.drop_tables()
    await db.close()


def tree_site(registry, models, **options):
    """Offer > tiers > (rewards, clauses > conditions); every model has a page without a key."""
    site = admin.Admin(registry, **options)
    clauses = admin.inline(models["NClause"], style="stacked", page={"inlines": [models["NCondition"]]})
    tiers = admin.inline(models["NTier"], style="stacked", page={"inlines": [models["NReward"], clauses]})
    site.register(models["NOffer"], {"inlines": [tiers]})
    for name in ("NTier", "NReward", "NClause", "NCondition", "NRemark", "NCategory", "NNote"):
        site.register(models[name])
    return site


def offer_with(registry, models, tier):
    site = admin.Admin(registry)
    site.register(models["NOffer"], {"inlines": [tier]})
    for name in ("NTier", "NReward", "NClause", "NCondition", "NRemark", "NNote"):
        site.register(models[name])
    return site


def keys(node):
    return [r["key"] for r in node["rows"]]


# -- the build ---------------------------------------------------------------------------------------------------------


async def test_a_tree_of_three_levels_builds(world):
    registry, _, models = world
    tree_site(registry, models).check()


async def test_a_tree_deeper_than_three_levels_is_refused(world):
    registry, _, models = world
    condition = admin.inline(models["NCondition"], style="stacked", page={"inlines": [models["NRemark"]]})
    clause = admin.inline(models["NClause"], style="stacked", page={"inlines": [condition]})
    tier = admin.inline(models["NTier"], style="stacked", page={"inlines": [clause]})
    with pytest.raises(admin.AdminConfigError, match="nests 4 levels; at most 3"):
        offer_with(registry, models, tier).check()


async def test_a_model_twice_on_one_path_is_refused(world):
    registry, _, models = world
    again = admin.inline(models["NCategory"], via="children", style="stacked", page={"inlines": [admin.inline(models["NCategory"], via="children")]})
    site = admin.Admin(registry)
    site.register(models["NCategory"], {"inlines": [again]})
    with pytest.raises(admin.AdminConfigError, match="NCategory is already on this path"):
        site.check()


async def test_an_inline_of_the_page_may_be_a_self_relation(world):
    registry, _, models = world
    site = admin.Admin(registry)
    site.register(models["NCategory"], {"inlines": [admin.inline(models["NCategory"], via="children")]})
    site.check()


async def test_a_nested_inline_whose_writer_has_no_service_is_refused_when_its_page_has_one(world):
    registry, _, models = world
    tier = admin.inline(models["NTier"], page={"inlines": [models["NReward"]]})
    site = admin.Admin(registry)
    site.register(models["NOffer"], {"inlines": [tier]})
    async def create(ctx, values):
        raise AssertionError("not called")

    site.register(models["NReward"], {"create": create})
    with pytest.raises(admin.AdminConfigError, match="inline main.NTier > inline main.NReward: the page of main.NReward has a service or host behavior"):
        site.check()


async def test_the_page_of_a_node_must_show_the_field_that_its_child_inline_needs(tmp_path):
    # `NSlot.code` is a generated column, so the detail of the page has no field for it; `NBay` points at it.
    registry = monorm.Registry()
    models = load_project(tmp_path, "sqlite", SLOT_SCHEMA, apps=("admin",), registry=registry)
    site = admin.Admin(registry)
    site.register(models["NSlot"], {"inlines": [models["NBay"]]})
    with pytest.raises(admin.AdminConfigError, match="shows no field code for inline"):
        site.check()
    nested = admin.Admin(registry)
    nested.register(models["NHost"], {"inlines": [admin.inline(models["NSlot"], page={"inlines": [models["NBay"]]})]})
    with pytest.raises(admin.AdminConfigError, match="inline main.NSlot > inline main.NBay: the page of main.NSlot shows no field code for inline"):
        nested.check()


async def test_a_row_save_below_the_first_level_is_refused(world):
    registry, _, models = world
    tier = admin.inline(models["NTier"], style="stacked", page={"inlines": [admin.inline(models["NReward"], save="row")]})
    with pytest.raises(admin.AdminConfigError, match='save "row" is for an inline of the page'):
        offer_with(registry, models, tier).check()


async def test_an_inline_with_inlines_is_stacked(world):
    registry, _, models = world
    tier = admin.inline(models["NTier"], style="table", page={"inlines": [models["NReward"]]})
    with pytest.raises(admin.AdminConfigError, match='has nested inlines, so its style is "stacked"'):
        offer_with(registry, models, tier).check()


async def test_the_rows_of_one_path_stay_in_the_tree_budget(world):
    registry, _, models = world
    tier = admin.inline(models["NTier"], max=100, style="stacked", page={"inlines": [admin.inline(models["NReward"], max=30)]})
    with pytest.raises(admin.AdminConfigError, match="100 × 30 = 3000 rows; at most 2000"):
        offer_with(registry, models, tier).check()
    fits = admin.inline(models["NTier"], max=100, style="stacked", page={"inlines": [admin.inline(models["NReward"], max=20)]})
    offer_with(registry, models, fits).check()


# -- the metadata and the detail read ----------------------------------------------------------------------------------


async def test_an_inline_with_inlines_and_no_style_is_stacked_and_a_leaf_is_a_table(world):
    registry, db, models = world
    tier = admin.inline(models["NTier"], page={"inlines": [models["NReward"]]})
    client = offer_with(registry, models, tier).test_client(db, user=SU)
    meta = next(r for r in (await client.get("/admin/api/resources")).json()["resources"] if r["name"] == "main.NOffer")
    (tiers,) = meta["inlines"]
    assert (tiers["style"], tiers["inlines"][0]["style"]) == ("stacked", "table")


async def test_the_metadata_carries_the_tree_and_the_default_max_is_20_then_10(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    meta = next(r for r in (await client.get("/admin/api/resources")).json()["resources"] if r["name"] == "main.NOffer")
    (tiers,) = meta["inlines"]
    assert (tiers["name"], tiers["depth"], tiers["max"]) == ("tiers", 1, 20)
    assert [(n["name"], n["depth"], n["max"]) for n in tiers["inlines"]] == [("rewards", 2, 10), ("clauses", 2, 10)]
    assert [(n["name"], n["depth"]) for n in tiers["inlines"][1]["inlines"]] == [("conditions", 3)]
    assert tiers["inlines"][0]["inlines"] == []


async def test_the_detail_carries_the_rows_of_each_node_under_their_parent_row(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    r = await client.get(f"{OFFER}/1")
    assert r.status == 200, r.text
    tiers = r.json()["inlines"]["tiers"]
    assert keys(tiers) == ["1", "2"]
    bronze, silver = (row["inlines"] for row in tiers["rows"])
    assert (keys(bronze["rewards"]), keys(silver["rewards"])) == (["1", "2", "3"], ["4"])
    assert keys(bronze["clauses"]) == ["1"]
    assert keys(bronze["clauses"]["rows"][0]["inlines"]["conditions"]) == ["1", "2"]
    assert keys(silver["clauses"]["rows"][0]["inlines"]["conditions"]) == ["3"]


async def test_a_nested_node_truncates_at_its_own_max(world):
    registry, db, models = world
    tier = admin.inline(models["NTier"], style="stacked", page={"inlines": [admin.inline(models["NReward"], max=2)]})
    client = offer_with(registry, models, tier).test_client(db, user=SU)
    tiers = (await client.get(f"{OFFER}/1")).json()["inlines"]["tiers"]
    assert tiers["truncated"] is False
    rewards = tiers["rows"][0]["inlines"]["rewards"]
    assert (keys(rewards), rewards["truncated"]) == (["1", "2"], True)
    assert tiers["rows"][1]["inlines"]["rewards"]["truncated"] is False


async def test_the_page_strategy_hides_a_node_whose_page_does_not_allow_read(world):
    # Under the page strategy a node follows the page for the read permission, so only `allow` of the node page can hide it.
    registry, db, models = world
    reward = admin.inline(models["NReward"], page={"allow": ["create"]})
    tier = admin.inline(models["NTier"], page={"inlines": [reward, models["NClause"]]})
    client = offer_with(registry, models, tier).test_client(db, user=SU)
    below = (await client.get(f"{OFFER}/1")).json()["inlines"]["tiers"]["rows"][0]["inlines"]
    assert ("rewards" in below, len(below["clauses"]["rows"])) == (False, 1)
    meta = next(r for r in (await client.get("/admin/api/resources")).json()["resources"] if r["name"] == "main.NOffer")
    assert [n["name"] for n in meta["inlines"][0]["inlines"]] == ["clauses"]


async def test_a_model_is_an_inline_of_two_parents_in_one_tree(world):
    registry, db, models = world
    tier = admin.inline(models["NTier"], page={"inlines": [models["NNote"]]})
    site = admin.Admin(registry)
    site.register(models["NOffer"], {"inlines": [models["NNote"], tier]})
    for name in ("NTier", "NNote"):
        site.register(models[name])
    site.check()
    body = (await site.test_client(db, user=SU).get(f"{OFFER}/1")).json()["inlines"]
    assert keys(body["notes"]) == ["1"]
    bronze, silver = (row["inlines"]["notes"] for row in body["tiers"]["rows"])
    assert (keys(bronze), keys(silver)) == (["2", "3"], ["4"])


async def test_a_nested_change_set_is_refused_until_it_saves(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    body = {
        "set": {"name": "x"},
        "loaded": {"name": "Spring"},
        "inlines": {"tiers": {"update": [{"key": "1", "set": {"name": "B"}, "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}},
    }
    assert (await client.patch(f"{OFFER}/1", json=body)).status == 400
