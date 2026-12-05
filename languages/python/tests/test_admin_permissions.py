"""Permission strategies, sync and seeded roles, through `admin.test_client(user=...)`."""

import os

import pytest

import monorm
from _settings import load_project
from monorm import admin
from monorm_auth import UserMethods, UserQueries, make_password

PG_URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")
SCHEMA = """"""
ROLES = "/admin/api/resources/auth.Role"
LIST = "/admin/api/resources"


@pytest.fixture(params=["sqlite", "postgres"])
async def world(request, tmp_path):
    registry = monorm.Registry()
    models = load_project(tmp_path, request.param, SCHEMA, registry=registry, model_methods={"auth.User": UserMethods})
    monorm.use_query_set(models["auth.User"], UserQueries)
    url = "sqlite://:memory:" if request.param == "sqlite" else PG_URL
    try:
        db = await monorm.connect(url, registry=registry, default=False)
    except monorm.DatabaseError as e:
        pytest.skip(f"{url} not reachable: {e}")
    await db.drop_tables()
    await db.create_tables()
    pw = make_password("pw")
    await models["auth.User"].objects.using(db).insert_many(
        [{"username": name, "email": f"{name}@example.com", "password": pw, "is_superuser": name == "root"} for name in ("ann", "bob", "root")]
    )
    site = admin.Admin(registry)
    site.register(models["auth.Role"])
    site.register(models["auth.Permission"], {"allow": ["read"]})
    yield site, db, models
    await db.drop_tables()
    await db.close()


async def grant(db, models, username, names):
    """The user holds `names` through a role of the same name as the user."""
    perms = models["auth.Permission"]
    rows = [r for r in await perms.objects.using(db) if f"{r.label}.{r.codename}" in names]
    assert len(rows) == len(names)
    Role = models["auth.Role"]
    await Role.objects.using(db).insert_many([{"name": f"for-{username}"}])
    role = await Role.objects.using(db).filter(Role.name == f"for-{username}").first()
    user = await models["auth.User"].objects.using(db).filter(models["auth.User"].username == username).first()
    await models["auth.RolePermission"].objects.using(db).insert_many([{"role_id": role.id, "permission_id": p.id} for p in rows])
    await models["auth.UserRole"].objects.using(db).insert_many([{"user_id": user.id, "role_id": role.id}])
    return user.id


async def audit(db, models):
    entry = models["admin.AdminLogEntry"]
    return [(r.user_key, r.action, r.resource) for r in await entry.objects.using(db).order_by(entry.id)]


def test_each_strategy_lists_its_names(world):
    site, db, models = world
    assert site.permissions == [
        "admin.access",
        "auth.read_role",
        "auth.manage_role",
        "auth.read_permission",
        "auth.manage_permission",
        "admin.read_adminlogentry",
        "admin.manage_adminlogentry",
        "auth.read_userrole",
        "auth.manage_userrole",
    ]
    registry = site._registry
    model = admin.Admin(registry, permissions="model")
    model.register(models["auth.Role"], {"actions": ["export"], "field_permissions": ["see_name"]})
    assert model.permissions == [
        "admin.access",
        "auth.add_role",
        "auth.change_role",
        "auth.delete_role",
        "auth.view_role",
        "auth.see_name",
        "auth.export_role",
        "admin.add_adminlogentry",
        "admin.change_adminlogentry",
        "admin.delete_adminlogentry",
        "admin.view_adminlogentry",
        "auth.add_permission",
        "auth.change_permission",
        "auth.delete_permission",
        "auth.view_permission",
        "auth.add_userrole",
        "auth.change_userrole",
        "auth.delete_userrole",
        "auth.view_userrole",
    ]
    only = admin.Admin(registry, permissions="access")
    only.register(models["auth.Role"])
    assert only.permissions == ["admin.access"]


def test_perms_with_delete_adds_a_delete_name(world):
    site, db, models = world
    split = admin.Admin(site._registry)
    split.register(models["auth.Role"], {"perms": ["read", "manage", "delete"]})
    assert "auth.delete_role" in split.permissions


def test_a_wrong_permission_option_is_an_admin_config_error(world):
    site, db, models = world
    bad = [
        (admin.Admin(site._registry, permissions="roles"), None, "page"),
        (admin.Admin(site._registry), {"allow": ["write"]}, "allow"),
        (admin.Admin(site._registry), {"perms": ["read"]}, "perms"),
        (admin.Admin(site._registry, permissions="model"), {"perms": ["read", "manage"]}, "page strategy"),
        (admin.Admin(site._registry), {"actions": ["Bad.Name"]}, "lowercase"),
    ]
    for candidate, config, text in bad:
        candidate.register(models["auth.Role"], config)
        with pytest.raises(admin.AdminConfigError, match=text):
            candidate.check()
    with pytest.raises(admin.AdminConfigError, match="unknown option"):
        site.register(models["auth.User"], {"bogus": 1})  # type: ignore[typeddict-unknown-key]


def test_the_label_setting_is_an_error_because_the_app_label_decides(world):
    site, db, models = world
    with pytest.raises(admin.AdminConfigError, match="label is not an option.*app of the model"):
        admin.Admin(site._registry).register(models["auth.Role"], {"label": "staff"})  # type: ignore[typeddict-unknown-key]
    with pytest.raises(TypeError):
        admin.Admin(site._registry, label="staff")  # type: ignore[call-arg]


async def test_sync_creates_the_names_once_and_reports_stale_names_without_deleting_them(world):
    site, db, models = world
    first = await site.sync_permissions(db)
    assert first.created == 9 and first.stale == ()
    perm = models["auth.Permission"]
    await perm.objects.using(db).insert_many([{"label": "admin", "codename": "gone", "name": "Can gone"}, {"label": "other", "codename": "x", "name": "x"}])
    second = await site.sync_permissions(db)
    assert (second.created, second.stale) == (0, ("admin.gone",))
    assert await perm.objects.using(db).count() == 11


async def test_a_role_grant_reads_and_a_missing_grant_is_a_403_with_an_audit_row(world):
    site, db, models = world
    await site.sync_permissions(db)
    ann = await grant(db, models, "ann", ["admin.access", "auth.read_role"])
    bob = await grant(db, models, "bob", ["auth.read_role"])
    assert (await site.test_client(db, user={"key": ann}).get(ROLES)).status == 200
    assert (await site.test_client(db, user={"key": ann}).get("/admin/api/resources/auth.Permission")).status == 403
    assert (await site.test_client(db, user={"key": bob}).get(ROLES)).status == 403
    assert await audit(db, models) == [(str(ann), "permission_denied", "auth.Permission"), (str(bob), "permission_denied", "")]


async def test_manage_includes_read_and_model_view_or_change_reads(world):
    site, db, models = world
    await site.sync_permissions(db)
    ann = await grant(db, models, "ann", ["admin.access", "auth.manage_role"])
    assert (await site.test_client(db, user={"key": ann}).get(ROLES)).status == 200
    model = admin.Admin(site._registry, permissions="model")
    model.register(models["auth.Role"])
    await model.sync_permissions(db)
    bob = await grant(db, models, "bob", ["admin.access", "auth.change_role"])
    assert (await model.test_client(db, user={"key": bob}).get(ROLES)).status == 200
    assert (await model.test_client(db, user={"key": ann}).get(ROLES)).status == 403


async def test_a_superuser_has_everything_but_allow_limits_it_and_an_inactive_user_has_nothing(world):
    site, db, models = world
    su = {"is_superuser": True}
    assert (await site.test_client(db, user=su).get(ROLES)).status == 200
    assert (await site.test_client(db, user={**su, "is_active": False}).get(ROLES)).status == 403
    limited = admin.Admin(site._registry)
    limited.register(models["auth.Role"], {"allow": ["create"]})
    limited.register(models["auth.Permission"])
    assert (await limited.test_client(db, user=su).get(ROLES)).status == 403
    names = [r["name"] for r in (await limited.test_client(db, user=su).get(LIST)).json()["resources"]]
    assert names == ["auth.Permission", "admin.AdminLogEntry", "auth.UserRole"]


async def test_the_grants_cost_one_statement_for_a_user_and_none_for_a_superuser(world):
    site, db, models = world
    await site.sync_permissions(db)
    ann = await grant(db, models, "ann", ["admin.access", "auth.read_role"])
    root = await site.test_client(db, user={"is_superuser": True}).get(ROLES)
    plain = await site.test_client(db, user={"key": ann}).get(ROLES)
    assert plain.queries == root.queries + 1


async def test_metadata_has_only_what_the_user_can_use_and_the_filtered_names(world):
    site, db, models = world
    await site.sync_permissions(db)
    ann = await grant(db, models, "ann", ["admin.access", "auth.read_role", "auth.manage_permission"])
    body = (await site.test_client(db, user={"key": ann}).get(LIST)).json()
    assert [r["name"] for r in body["resources"]] == ["auth.Role", "auth.Permission"]
    assert body["permissions"] == ["admin.access", "auth.read_role", "auth.manage_permission"]
    bob = await grant(db, models, "bob", ["admin.access", "auth.read_role"])
    body = (await site.test_client(db, user={"key": bob}).get(LIST)).json()
    assert [r["name"] for r in body["resources"]] == ["auth.Role"]
    assert (await site.test_client(db, user={"key": 999}).get(LIST)).status == 403


async def test_pattern_grants_seed_roles_and_a_second_run_changes_nothing(world):
    site, db, models = world
    seeded = admin.Admin(site._registry, roles={"support": ["admin.*", "auth.*", "-admin.manage_*", "-auth.manage_*"], "reader": ["auth.read_role"]})
    seeded.register(models["auth.Role"])
    seeded.register(models["auth.Permission"])
    await seeded.sync_permissions(db)
    first = await seeded.seed_roles(db)
    assert (len(first.roles_created), first.grants) == (2, 6)
    assert (await seeded.seed_roles(db)).grants == 0 and (await seeded.seed_roles(db)).roles_created == ()
    role = models["auth.Role"]
    support = await role.objects.using(db).filter(role.name == "support").first()
    rows = await models["auth.RolePermission"].objects.using(db).filter(models["auth.RolePermission"].role_id == support.id)
    assert len(rows) == 5
    assert await role.objects.using(db).count() == 2


async def test_a_pattern_that_matches_nothing_and_a_missing_sync_are_errors(world):
    site, db, models = world
    typo = admin.Admin(site._registry, roles={"support": ["orders.*"]})
    typo.register(models["auth.Role"])
    with pytest.raises(admin.AdminConfigError, match="matches no permission name") as exc:
        await typo.seed_roles(db)
    assert exc.value.code == "config.role_grant"
    brackets = admin.Admin(site._registry, roles={"support": ["auth.[ar]*"]})
    brackets.register(models["auth.Role"])
    with pytest.raises(admin.AdminConfigError, match=r"has \[ or \]"):
        await brackets.seed_roles(db)
    unsynced = admin.Admin(site._registry, roles={"support": ["auth.read_role"]})
    unsynced.register(models["auth.Role"])
    with pytest.raises(admin.AdminConfigError, match="sync-permissions"):
        await unsynced.seed_roles(db)


async def test_a_user_without_the_view_permission_gets_no_home_count_card(world):
    site, db, models = world
    counted = admin.Admin(site._registry)
    counted.register(models["auth.Role"], {"count": True})
    counted.register(models["auth.Permission"], {"count": True, "allow": ["read"]})
    await counted.sync_permissions(db)
    ann = await grant(db, models, "ann", ["admin.access", "auth.read_role"])
    bob = await grant(db, models, "bob", ["admin.access"])
    assert sorted((await counted.test_client(db, user={"key": ann}).get(f"{LIST}?counts=1")).json()["counts"]) == ["auth.Role"]
    assert (await counted.test_client(db, user={"key": bob}).get(f"{LIST}?counts=1")).json()["counts"] == {}
