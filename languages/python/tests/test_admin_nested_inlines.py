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
  @@map("n_offers")
}

model NTier {
  id       Int       @id @default(autoincrement())
  offer_id Int
  name     String    @db.VarChar(20)
  offer    NOffer    @relation(fields: [offer_id], references: [id], onDelete: Cascade)
  rewards  NReward[]
  clauses  NClause[]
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

model NCategory {
  id        Int         @id @default(autoincrement())
  parent_id Int?
  name      String      @db.VarChar(20)
  parent    NCategory?  @relation("tree", fields: [parent_id], references: [id])
  children  NCategory[] @relation("tree")
  @@map("n_categories")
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
    yield registry, db, models
    await db.drop_tables()
    await db.close()


def tree_site(registry, models, **options):
    """Offer > tiers > (rewards, clauses > conditions); every model has a page without a key."""
    site = admin.Admin(registry, **options)
    clauses = admin.inline(models["NClause"], style="stacked", page={"inlines": [models["NCondition"]]})
    tiers = admin.inline(models["NTier"], style="stacked", page={"inlines": [models["NReward"], clauses]})
    site.register(models["NOffer"], {"inlines": [tiers]})
    for name in ("NTier", "NReward", "NClause", "NCondition", "NRemark", "NCategory"):
        site.register(models[name])
    return site


def offer_with(registry, models, tier):
    site = admin.Admin(registry)
    site.register(models["NOffer"], {"inlines": [tier]})
    for name in ("NTier", "NReward", "NClause", "NCondition", "NRemark"):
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


async def test_a_nested_change_set_is_refused_until_it_saves(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    body = {
        "set": {"name": "x"},
        "loaded": {"name": "Spring"},
        "inlines": {"tiers": {"update": [{"key": "1", "set": {"name": "B"}, "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}},
    }
    assert (await client.patch(f"{OFFER}/1", json=body)).status == 400
