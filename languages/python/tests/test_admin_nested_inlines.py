"""Admin nested inlines: the page of an inline holds inlines, so a record shows a tree of rows. Build refusals, metadata, detail read, permissions and the nested write, on PostgreSQL and SQLite."""

import inspect
import os
from pathlib import Path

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
  tier    NTier  @relation(fields: [tier_id], references: [id], onDelete: Restrict)
  @@map("n_rewards")
}

model NClause {
  id         Int          @id @default(autoincrement())
  tier_id    Int
  name       String       @db.VarChar(20)
  tier       NTier        @relation(fields: [tier_id], references: [id], onDelete: Restrict)
  conditions NCondition[]
  @@map("n_clauses")
}

model NCondition {
  id        Int       @id @default(autoincrement())
  clause_id Int
  text      String    @db.VarChar(20)
  clause    NClause   @relation(fields: [clause_id], references: [id], onDelete: Restrict)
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




# -- the nested write --------------------------------------------------------------------------------------------------

REWARDS = [(1, 1, "r1"), (2, 1, "r2"), (3, 1, "r3"), (4, 2, "r4"), (5, 3, "r5")]
NODE = "main.NOffer.tiers"


async def table(db, models, name, *cols):
    model = models[name]
    return [tuple(getattr(r, c) for c in cols) for r in await model.objects.using(db).order_by(model.id)]


async def rewards(db, models):
    return await table(db, models, "NReward", "id", "tier_id", "label")


async def audit(db, models):
    entry = models["admin.AdminLogEntry"]
    return [f"{r.action} {r.record_key} {(r.changes or {}).get('inline', '-')}" for r in await entry.objects.using(db).order_by(entry.id)]


def offer(inlines):
    """An unchanged page row: the save only carries the inlines."""
    return {"set": {"name": "Spring"}, "loaded": {"name": "Spring"}, "inlines": inlines}


def capped(registry, models, max):
    tier = admin.inline(models["NTier"], max=10, style="stacked", page={"inlines": [admin.inline(models["NReward"], max=max)]})
    return offer_with(registry, models, tier)


async def test_a_new_tier_with_rewards_and_a_clause_saves_in_one_request_with_one_audit_row_each(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    tier = {
        "set": {"name": "Gold"},
        "inlines": {
            "rewards": {"create": [{"set": {"label": "a"}}, {"set": {"label": "b"}}]},
            "clauses": {"create": [{"set": {"name": "k"}, "inlines": {"conditions": {"create": [{"set": {"text": "t"}}]}}}]},
        },
    }
    r = await client.patch(f"{OFFER}/1", json=offer({"tiers": {"create": [tier]}}))
    assert r.status == 200, r.text
    assert (await table(db, models, "NTier", "id", "offer_id", "name"))[3:] == [(4, 1, "Gold")]
    assert (await rewards(db, models))[5:] == [(6, 4, "a"), (7, 4, "b")]
    assert (await table(db, models, "NClause", "id", "tier_id", "name"))[2:] == [(3, 4, "k")]
    assert (await table(db, models, "NCondition", "id", "clause_id", "text"))[3:] == [(4, 3, "t")]
    log = await audit(db, models)
    for want in (f"create 4 {NODE}", f"create 6 {NODE}.rewards", f"create 3 {NODE}.clauses", f"create 4 {NODE}.clauses.conditions"):
        assert want in log, (want, log)
    assert len(log) == 5, log


async def test_a_new_tier_works_on_a_new_offer_too(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    body = {"set": {"name": "Fresh"}, "inlines": {"tiers": {"create": [{"set": {"name": "T"}, "inlines": {"rewards": {"create": [{"set": {"label": "x"}}]}}}]}}}
    r = await client.post(OFFER, json=body)
    assert r.status == 201, r.text
    assert (await rewards(db, models))[5:] == [(6, 4, "x")]
    assert (await table(db, models, "NTier", "id", "offer_id"))[3:] == [(4, 3)]


async def test_a_children_only_entry_writes_no_row_and_no_audit_row_for_the_tier(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    update = {"key": "2", "set": {"label": "R2"}, "loaded": {"label": "r2"}}
    body = offer({"tiers": {"update": [{"key": "1", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}], "update": [update]}}}]}})
    r = await client.patch(f"{OFFER}/1", json=body)
    assert r.status == 200, r.text
    assert await rewards(db, models) == [(1, 1, "r1"), (2, 1, "R2"), (3, 1, "r3"), (4, 2, "r4"), (5, 3, "r5"), (6, 1, "n")]
    assert await audit(db, models) == [f"update 2 {NODE}.rewards", f"create 6 {NODE}.rewards"]


async def test_a_reward_key_under_another_tier_is_a_404_and_writes_nothing(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    # Reward 5 belongs to tier 3 of the other offer; reward 4 to tier 2 of this offer.
    for key in ("5", "4"):
        entry = {"key": "1", "set": {"name": "B2"}, "loaded": {"name": "Bronze"}, "inlines": {"rewards": {"update": [{"key": key, "set": {"label": "forged"}, "loaded": {"label": "x"}}]}}}
        assert (await client.patch(f"{OFFER}/1", json=offer({"tiers": {"update": [entry]}}))).status == 404
    other = offer({"tiers": {"update": [{"key": "3", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}})
    assert (await client.patch(f"{OFFER}/1", json=other)).status == 404
    assert await rewards(db, models) == REWARDS
    assert (await table(db, models, "NTier", "name"))[0] == ("Bronze",)
    assert await audit(db, models) == []


async def test_a_stale_value_at_level_three_is_a_409_that_names_the_path(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    condition = {"key": "2", "set": {"text": "new"}, "loaded": {"text": "old"}}
    clause = {"key": "1", "inlines": {"conditions": {"update": [condition]}}}
    r = await client.patch(f"{OFFER}/1", json=offer({"tiers": {"update": [{"key": "1", "inlines": {"clauses": {"update": [clause]}}}]}}))
    assert r.status == 409, r.text
    assert r.json()["conflicts"]["tiers[1].clauses[1].conditions[2].text"] == {"loaded": "old", "current": "x2"}
    assert (await table(db, models, "NCondition", "text"))[1] == ("x2",)
    assert await audit(db, models) == []


async def test_a_problem_at_level_two_is_a_422_with_the_path_and_writes_nothing(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    tiers = {"create": [{"set": {"name": "ok"}, "inlines": {"rewards": {"create": [{"set": {"label": "fine"}}, {"set": {}}]}}}, {"set": {}}]}
    r = await client.patch(f"{OFFER}/1", json=offer({"tiers": tiers}))
    assert r.status == 422, r.text
    body = r.json()
    assert body["fields"]["tiers[+0].rewards[+1].label"] == ["This field is required."]
    assert body["fields"]["tiers[+1].name"] == ["This field is required."]
    assert "rows" not in body
    assert len(await table(db, models, "NTier", "id")) == 3
    assert await rewards(db, models) == REWARDS
    assert await audit(db, models) == []


async def test_the_row_cap_counts_the_rows_under_each_parent_row_and_nets_out_deletes(world):
    registry, db, models = world
    client = capped(registry, models, 3).test_client(db, user=SU)
    # Tier 1 holds three rewards already: one more is over, one more with one delete is not. Tier 2 holds one.
    over = offer({"tiers": {"update": [{"key": "1", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}})
    r = await client.patch(f"{OFFER}/1", json=over)
    assert r.status == 422, r.text
    assert r.json()["form"] == ["Rewards holds at most 3 rows."]
    assert r.json()["rows"]["tiers[1]"] == ["Rewards holds at most 3 rows."]
    assert await rewards(db, models) == REWARDS
    net = offer({"tiers": {"update": [
        {"key": "1", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}], "delete": ["3"]}}},
        {"key": "2", "inlines": {"rewards": {"create": [{"set": {"label": "m"}}, {"set": {"label": "o"}}]}}},
    ]}})
    r = await client.patch(f"{OFFER}/1", json=net)
    assert r.status == 200, r.text
    assert await rewards(db, models) == [(1, 1, "r1"), (2, 1, "r2"), (4, 2, "r4"), (5, 3, "r5"), (6, 1, "n"), (7, 2, "m"), (8, 2, "o")]


async def test_a_change_set_over_the_request_cap_is_a_400(world):
    registry, db, models = world
    client = capped(registry, models, 200).test_client(db, user=SU)
    many = [{"set": {"label": f"r{i}"}} for i in range(200)]
    tiers = [{"set": {"name": f"t{i}"}, "inlines": {"rewards": {"create": many}}} for i in range(10)]
    assert (await client.patch(f"{OFFER}/1", json=offer({"tiers": {"create": tiers}}))).status == 400
    assert len(await table(db, models, "NTier", "id")) == 3


async def test_a_key_in_another_spelling_is_the_same_row_and_the_path_has_the_encoded_key(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    # "01" and "1" are the key 1: an update and a delete of it in one change set is a row twice.
    twice = offer({"tiers": {"update": [{"key": "01", "inlines": {}}], "delete": ["1"]}})
    assert (await client.patch(f"{OFFER}/1", json=twice)).status == 400
    assert len(await table(db, models, "NTier", "id")) == 3
    # A conflict names the row by its encoded key, not by the text that the client sent.
    stale = offer({"tiers": {"update": [{"key": "01", "set": {"name": "New"}, "loaded": {"name": "Old"}}]}})
    r = await client.patch(f"{OFFER}/1", json=stale)
    assert r.status == 409, r.text
    assert r.json()["conflicts"]["tiers[1].name"] == {"loaded": "Old", "current": "Bronze"}
    assert await audit(db, models) == []


async def test_the_structural_refusals_are_400(world):
    registry, db, models = world
    client = tree_site(registry, models).test_client(db, user=SU)
    r1 = {"key": "1", "set": {"label": "x"}, "loaded": {"label": "r1"}}
    cases = {
        "inlines under a delete entry": {"tiers": {"delete": [{"key": "2", "inlines": {"rewards": {}}}]}},
        "a name that is not a child": {"tiers": {"update": [{"key": "1", "inlines": {"nope": {}}}]}},
        "an update under a new row": {"tiers": {"create": [{"set": {"name": "n"}, "inlines": {"rewards": {"update": [r1]}}}]}},
        "a delete under a new row": {"tiers": {"create": [{"set": {"name": "n"}, "inlines": {"rewards": {"delete": ["1"]}}}]}},
        "a list over 200": {"tiers": {"create": [{"set": {"name": "n"}} for _ in range(201)]}},
        "a key twice": {"tiers": {"update": [{"key": "1", "inlines": {}}, {"key": "1", "inlines": {}}]}},
        "an update with no set and no inlines": {"tiers": {"update": [{"key": "1"}]}},
    }
    for what, inlines in cases.items():
        r = await client.patch(f"{OFFER}/1", json=offer(inlines))
        assert r.status == 400, (what, r.text)
    assert len(await table(db, models, "NTier", "id")) == 3
    assert await audit(db, models) == []


async def test_a_row_that_cannot_change_closes_its_whole_subtree_even_for_a_children_only_entry(world):
    registry, db, models = world
    tier_model = models["NTier"]
    clauses = admin.inline(models["NClause"], style="stacked", page={"inlines": [admin.inline(models["NCondition"])]})
    tier = admin.inline(tier_model, style="stacked", page={"can": {"change": tier_model.name != "Bronze"}, "inlines": [admin.inline(models["NReward"]), clauses]})
    client = offer_with(registry, models, tier).test_client(db, user=SU)
    # Tier 1 (Bronze) is locked: its rewards and clauses cannot change.
    locked = (
        {"tiers": {"update": [{"key": "1", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}},
        {"tiers": {"update": [{"key": "1", "inlines": {"clauses": {"update": [{"key": "1", "inlines": {"conditions": {"create": [{"set": {"text": "n"}}]}}}]}}}]}},
    )
    for inlines in locked:
        assert (await client.patch(f"{OFFER}/1", json=offer(inlines))).status == 403
    assert await rewards(db, models) == REWARDS
    assert await table(db, models, "NCondition", "id", "text") == [(1, "x1"), (2, "x2"), (3, "x3")]
    # A refusal leaves one denial row for each request and no write row.
    assert [a.split()[0] for a in await audit(db, models)] == ["permission_denied"] * 2
    open_ = offer({"tiers": {"update": [{"key": "2", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}})
    assert (await client.patch(f"{OFFER}/1", json=open_)).status == 200


async def test_deleting_a_tier_deletes_its_rows_bottom_up_with_one_audit_row_each(world):
    registry, db, models = world
    # The foreign keys restrict: the tier goes only after its rewards, clauses and conditions.
    client = tree_site(registry, models).test_client(db, user=SU)
    r = await client.patch(f"{OFFER}/1", json=offer({"tiers": {"delete": ["1"]}}))
    assert r.status == 200, r.text
    assert await table(db, models, "NTier", "id") == [(2,), (3,)]
    assert await rewards(db, models) == [(4, 2, "r4"), (5, 3, "r5")]
    assert await table(db, models, "NClause", "id") == [(2,)]
    assert await table(db, models, "NCondition", "id") == [(3,)]
    assert await audit(db, models) == [
        f"delete 1 {NODE}.rewards", f"delete 2 {NODE}.rewards", f"delete 3 {NODE}.rewards",
        f"delete 1 {NODE}.clauses.conditions", f"delete 2 {NODE}.clauses.conditions", f"delete 1 {NODE}.clauses", f"delete 1 {NODE}",
    ]


async def test_a_subtree_delete_is_refused_when_a_node_below_does_not_allow_delete(world):
    registry, db, models = world
    tier = admin.inline(models["NTier"], style="stacked", page={"inlines": [admin.inline(models["NReward"], delete=False)]})
    client = offer_with(registry, models, tier).test_client(db, user=SU)
    r = await client.patch(f"{OFFER}/1", json=offer({"tiers": {"delete": ["1"]}}))
    assert r.status == 403, r.text
    assert len(await table(db, models, "NTier", "id")) == 3
    assert await rewards(db, models) == REWARDS
    assert await audit(db, models) == []


async def test_a_subtree_over_the_node_max_is_a_422_at_the_row(world):
    registry, db, models = world
    tier = admin.inline(models["NTier"], style="stacked", page={"inlines": [admin.inline(models["NReward"], max=2)]})
    client = offer_with(registry, models, tier).test_client(db, user=SU)
    r = await client.patch(f"{OFFER}/1", json=offer({"tiers": {"delete": ["1"]}}))
    assert r.status == 422, r.text
    assert r.json()["rows"]["tiers[1]"] == ["holds more than 2 Rewards: delete them on their page first"]
    assert len(await table(db, models, "NTier", "id")) == 3


async def test_a_row_inline_takes_with_parent_children_in_its_own_save(world):
    registry, db, models = world
    tier = admin.inline(models["NTier"], save="row", style="stacked", page={"inlines": [admin.inline(models["NReward"])]})
    client = offer_with(registry, models, tier).test_client(db, user=SU)
    create = {"set": {"name": "Row"}, "inlines": {"rewards": {"create": [{"set": {"label": "a"}}, {"set": {"label": "b"}}]}}}
    r = await client.post(f"{OFFER}/1/inlines/tiers", json=create)
    assert r.status == 201, r.text
    assert (await rewards(db, models))[5:] == [(6, 4, "a"), (7, 4, "b")]
    update = {"set": {"name": "Row2"}, "loaded": {"name": "Row"}, "inlines": {"rewards": {"update": [{"key": "6", "set": {"label": "A"}, "loaded": {"label": "a"}}], "delete": ["7"]}}}
    r = await client.patch(f"{OFFER}/1/inlines/tiers/4", json=update)
    assert r.status == 200, r.text
    assert (await rewards(db, models))[5:] == [(6, 4, "A")]
    log = await audit(db, models)
    assert f"update 6 {NODE}.rewards" in log and f"delete 7 {NODE}.rewards" in log, log
    # A reward of another tier is not reachable through this one.
    forged = {"set": {"name": "Row3"}, "loaded": {"name": "Row2"}, "inlines": {"rewards": {"update": [{"key": "5", "set": {"label": "x"}, "loaded": {"label": "r5"}}]}}}
    assert (await client.patch(f"{OFFER}/1/inlines/tiers/4", json=forged)).status == 404


async def test_a_node_that_cannot_update_or_create_closes_the_ops_of_its_subtree_and_the_server_agrees(world):
    registry, db, models = world
    tier = admin.inline(models["NTier"], style="stacked", page={"allow": ["read", "delete"], "inlines": [admin.inline(models["NReward"])]})
    client = offer_with(registry, models, tier).test_client(db, user=SU)
    meta = next(r for r in (await client.get("/admin/api/resources")).json()["resources"] if r["name"] == "main.NOffer")
    node = meta["inlines"][0]
    assert (node["ops"], node["inlines"][0]["ops"]) == (["delete"], [])
    body = offer({"tiers": {"update": [{"key": "1", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}})
    assert (await client.patch(f"{OFFER}/1", json=body)).status == 403
    assert await rewards(db, models) == REWARDS


# -- the bridge: a page with a service gets the nested change set -----------------------------------------------------------


def service_site(registry, models, update):
    """Offer with a service, over the tree of ``tree_site``: the admin applies no row, the service does."""
    site = admin.Admin(registry)
    clauses = admin.inline(models["NClause"], style="stacked", page={"inlines": [models["NCondition"]]})
    tiers = admin.inline(models["NTier"], style="stacked", page={"inlines": [models["NReward"], clauses]})
    site.register(models["NOffer"], {"update": update, "inlines": [tiers]})
    for name in ("NTier", "NReward", "NClause", "NCondition", "NRemark", "NCategory", "NNote"):
        site.register(models[name])
    return site


def tree_body():
    gold = {"set": {"name": "Gold"}, "inlines": {"rewards": {"create": [{"set": {"label": "a"}}]}, "clauses": {"create": [{"set": {"name": "k"}, "inlines": {"conditions": {"create": [{"set": {"text": "t"}}]}}}]}}}
    stored = {"key": "1", "inlines": {"clauses": {"update": [{"key": "1", "inlines": {"conditions": {"update": [{"key": "2", "set": {"text": "new"}, "loaded": {"text": "x2"}}]}}}]}}}
    return offer({"tiers": {"create": [gold], "update": [stored], "delete": ["2"]}})


WALKED = [
    ("create", "tiers[+0]"),
    ("create", "tiers[+0].clauses[+0]"),
    ("create", "tiers[+0].clauses[+0].conditions[+0]"),
    ("create", "tiers[+0].rewards[+0]"),
    ("delete", "tiers[2]"),
    ("delete", "tiers[2].clauses[2]"),
    ("delete", "tiers[2].clauses[2].conditions[3]"),
    ("delete", "tiers[2].rewards[4]"),
    ("update", "tiers[1]"),
    ("update", "tiers[1].clauses[1]"),
    ("update", "tiers[1].clauses[1].conditions[2]"),
]


def walked(inlines):
    """Every row of the tree as ``(kind, path)``, sorted."""
    out = [(kind, row["path"]) for spec in inlines.values() for kind in ("create", "update", "delete") for row in spec[kind]]
    out += [p for spec in inlines.values() for kind in ("create", "update", "delete") for row in spec[kind] for p in walked(row["inlines"])]
    return sorted(out)


def pins_below_created(inlines, created=False):
    """The pin values of every node below a created row."""
    out = []
    for spec in inlines.values():
        if created:
            out += [p["value"] for p in spec["pin"]]
        for kind in ("create", "update", "delete"):
            for row in spec[kind]:
                out += pins_below_created(row["inlines"], created or kind == "create")
    return out


async def write_rows(db, inlines, parent):
    """What a service does with the tree: a node pins its rows to the parent row, and a created row hands its id to its children."""
    for spec in inlines.values():
        model = spec["model"]
        pin = {p["child"]: parent[p["parent"]] if p["value"] is None else p["value"] for p in spec["pin"]}
        for row in spec["delete"]:
            await write_rows(db, row["inlines"], row["key"])
            await model.objects.using(db).filter(model.id == row["key"]["id"]).delete()
        for row in spec["update"]:
            if row["set"]:
                await model.objects.using(db).filter(model.id == row["key"]["id"]).update(**row["set"])
            await write_rows(db, row["inlines"], row["key"])
        for row in spec["create"]:
            made = await model.objects.using(db).insert(**row["set"], **pin)
            await write_rows(db, row["inlines"], {"id": made.id})


async def update(ctx, qs, changes):
    async with ctx.database.transaction():
        await qs.update(**changes)
        await write_rows(ctx.database, ctx.inlines, ctx.key)


async def test_a_page_service_gets_the_nested_change_set_with_paths_and_null_pins_and_writes_the_tree(world):
    registry, db, models = world
    seen = {}

    async def update(ctx, qs, changes):
        seen["inlines"] = ctx.inlines
        async with ctx.database.transaction():
            await write_rows(ctx.database, ctx.inlines, {"id": ctx.key["id"]})

    client = service_site(registry, models, update).test_client(db, user=SU)
    r = await client.patch(f"{OFFER}/1", json=tree_body())
    assert r.status == 200, r.text
    assert walked(seen["inlines"]) == WALKED
    assert pins_below_created(seen["inlines"]) == [None] * 3
    assert seen["inlines"]["tiers"]["pin"] == [{"child": "offer_id", "parent": "id", "value": 1}]
    level3 = seen["inlines"]["tiers"]["update"][0]["inlines"]["clauses"]["update"][0]["inlines"]["conditions"]["update"][0]
    assert (level3["key"], level3["set"], level3["before"]["text"]) == ({"id": 2}, {"text": "new"}, "x2")
    assert (await table(db, models, "NTier", "id", "offer_id", "name")) == [(1, 1, "Bronze"), (3, 2, "Gold"), (4, 1, "Gold")]
    assert (await rewards(db, models)) == [(1, 1, "r1"), (2, 1, "r2"), (3, 1, "r3"), (5, 3, "r5"), (6, 4, "a")]
    assert (await table(db, models, "NCondition", "id", "clause_id", "text")) == [(1, 1, "x1"), (2, 1, "new"), (4, 3, "t")]
    entry = models["admin.AdminLogEntry"]
    rows = await entry.objects.using(db).order_by(entry.id)
    assert [r.action for r in rows] == ["update"], "the admin writes one audit row for the record, no row for the inline rows"
    assert "tiers" in rows[0].changes["inlines"], rows[0].changes


async def test_the_service_of_the_docs_updates_the_record_and_writes_the_tree(world):
    registry, db, models = world
    body = tree_body()
    body["set"], body["loaded"] = {"name": "Summer"}, {"name": "Spring"}
    client = service_site(registry, models, update).test_client(db, user=SU)
    r = await client.patch(f"{OFFER}/1", json=body)
    assert r.status == 200, r.text
    assert (await table(db, models, "NOffer", "id", "name"))[0] == (1, "Summer")
    assert (await table(db, models, "NTier", "id", "offer_id", "name")) == [(1, 1, "Bronze"), (3, 2, "Gold"), (4, 1, "Gold")]
    assert (await rewards(db, models)) == [(1, 1, "r1"), (2, 1, "r2"), (3, 1, "r3"), (5, 3, "r5"), (6, 4, "a")]


async def test_the_page_service_of_a_row_inline_gets_the_nested_change_set(world):
    registry, db, models = world
    seen = {}

    async def row_update(ctx, qs, changes):
        seen["walked"] = walked(ctx.inlines)
        seen["pins"] = [p["value"] for p in ctx.inlines["rewards"]["pin"]]

    site = admin.Admin(registry)
    tier = admin.inline(models["NTier"], save="row", style="stacked", page={"inlines": [admin.inline(models["NReward"])]})
    site.register(models["NOffer"], {"inlines": [tier]})
    site.register(models["NTier"], {"update": row_update})
    for name in ("NReward", "NClause", "NCondition", "NRemark", "NCategory", "NNote"):
        site.register(models[name])
    body = {"set": {"name": "B2"}, "loaded": {"name": "Bronze"}, "inlines": {"rewards": {"create": [{"set": {"label": "n"}}], "delete": ["1"]}}}
    r = await site.test_client(db, user=SU).patch(f"{OFFER}/1/inlines/tiers/1", json=body)
    assert r.status == 200, r.text
    assert seen["walked"] == [("create", "rewards[+0]"), ("delete", "rewards[1]")]
    assert seen["pins"] == [1], "the node sits under the stored tier, so its pin holds the key"
    assert (await rewards(db, models)) == REWARDS, "the admin applies no row of a service tree"


async def test_a_threaded_sync_service_gets_the_nested_change_set(world):
    registry, db, models = world
    seen = {}

    @admin.threaded
    def update(ctx, qs, changes):
        seen["walked"] = walked(ctx.inlines)
        seen["pins"] = pins_below_created(ctx.inlines)
        seen["model"] = ctx.inlines["tiers"]["model"].__name__
        ctx.run(models["NNote"].objects.using(ctx.database).insert(offer_id=1, body="sync"))

    client = service_site(registry, models, update).test_client(db, user=SU)
    r = await client.patch(f"{OFFER}/1", json=tree_body())
    assert r.status == 200, r.text
    assert (seen["walked"], seen["pins"], seen["model"]) == (WALKED, [None] * 3, "NTier")
    assert len(await table(db, models, "NTier", "id")) == 3, "the admin applies no row of a service tree"
    assert (await rewards(db, models)) == REWARDS
    assert (await table(db, models, "NNote", "body"))[-1] == ("sync",)


async def test_a_service_validation_error_at_a_level_three_path_shows_at_that_key(world):
    registry, db, models = world
    level3 = "tiers[1].clauses[1].conditions[2].text"
    created = "tiers[+0].rewards[+0].label"

    async def update(ctx, qs, changes):
        raise monorm.ValidationError({level3: "Too old.", created: ["Taken."], "tiers[+7].name": "Nobody.", "tiers[1": "Broken."})

    client = service_site(registry, models, update).test_client(db, user=SU)
    r = await client.patch(f"{OFFER}/1", json=tree_body())
    assert r.status == 422, r.text
    body = r.json()
    assert body["fields"] == {level3: ["Too old."], created: ["Taken."]}
    assert sorted(body["form"]) == ["tiers[+7].name: Nobody.", "tiers[1: Broken."]
    assert await rewards(db, models) == REWARDS


async def test_a_service_validation_error_that_names_a_whole_row_shows_at_the_row(world):
    registry, db, models = world

    async def update(ctx, qs, changes):
        raise monorm.ValidationError({"tiers[1].clauses[1]": "Closed."})

    client = service_site(registry, models, update).test_client(db, user=SU)
    body = offer({"tiers": {"update": [{"key": "1", "inlines": {"clauses": {"update": [{"key": "1", "set": {"name": "c9"}, "loaded": {"name": "c1"}}]}}}]}})
    r = await client.patch(f"{OFFER}/1", json=body)
    assert r.status == 422, r.text
    assert r.json()["rows"] == {"tiers[1].clauses[1]": ["Closed."]}
    assert any("Closed." in m for m in r.json()["form"])


def test_the_docs_example_is_the_walker_that_the_tests_run():
    docs = (Path(__file__).resolve().parents[3] / "docs" / "apps" / "admin.md").read_text()
    assert inspect.getsource(write_rows).rstrip() in docs
    assert inspect.getsource(update).rstrip() in docs
