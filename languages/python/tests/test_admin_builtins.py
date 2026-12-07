"""The built-in resources of the admin on the auth tables: roles, permissions, role membership and the read-only audit log."""

import os

import pytest

import monorm
from _settings import load_project
from monorm import admin
from monorm_auth import UserMethods, UserQueries, make_password

PG_URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")
SCHEMA = """"""
API = "/admin/api"
SU = {"is_superuser": True}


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
    await models["auth.User"].objects.using(db).insert_many([{"username": "ann", "email": "ann@example.com", "password": make_password("pw")}])
    await models["auth.Role"].objects.using(db).insert_many([{"name": "editor"}])
    site = admin.Admin(registry)
    site.register(models["auth.User"], {"field_roles": {"password": "password"}})
    await site.sync_permissions(db)
    # A permission that no admin option names must not reach the role form.
    await models["auth.Permission"].objects.using(db).insert_many([{"label": "other", "codename": "x", "name": "Can x"}])
    yield site, db, models
    await db.drop_tables()
    await db.close()


async def test_the_built_in_resources_are_listed_without_any_registration(world):
    site, db, _ = world
    body = (await site.test_client(db, user=SU).get(f"{API}/resources")).json()
    assert [r["name"] for r in body["resources"]] == ["auth.User", "admin.AdminLogEntry", "auth.Permission", "auth.Role", "auth.UserRole"]


async def test_the_role_form_offers_only_the_permission_names_of_the_site(world):
    site, db, _ = world
    client = site.test_client(db, user=SU)
    items = (await client.get(f"{API}/autocomplete/auth.Role/permissions?limit=50")).json()["items"]
    labels = [i["label"] for i in items]
    assert len(labels) == len(site.permissions) and "Can x" not in labels
    assert "Can read role" in labels


async def test_the_audit_log_is_read_only_even_for_a_superuser(world):
    site, db, _ = world
    client = site.test_client(db, user=SU)
    assert (await client.get(f"{API}/resources/admin.AdminLogEntry")).status == 200
    for reply in (
        await client.post(f"{API}/resources/admin.AdminLogEntry", json={"set": {"action": "login"}}),
        await client.patch(f"{API}/resources/admin.AdminLogEntry/1", json={"set": {"action": "x"}}),
        await client.delete(f"{API}/resources/admin.AdminLogEntry/1"),
    ):
        assert reply.status == 403, reply.text


async def test_the_role_membership_of_a_user_is_a_resource(world):
    site, db, models = world
    client = site.test_client(db, user=SU)
    user = await models["auth.User"].objects.using(db).filter(models["auth.User"].username == "ann").first()
    role = await models["auth.Role"].objects.using(db).filter(models["auth.Role"].name == "editor").first()
    made = await client.post(f"{API}/resources/auth.UserRole", json={"set": {"user_id": user.id, "role_id": role.id}})
    assert made.status == 201, made.text
    listed = (await client.get(f"{API}/resources/auth.UserRole")).json()
    names = [c["label"] for c in listed["columns"]]
    rows = [dict(zip(names, row)) for row in listed["rows"]]
    assert [(r["user_id"], r["role_id"]) for r in rows] == [(user.id, role.id)]


async def test_the_user_page_never_shows_lists_or_accepts_the_password_hash(world):
    site, db, models = world
    client = site.test_client(db, user=SU)
    user = await models["auth.User"].objects.using(db).filter(models["auth.User"].username == "ann").first()
    hash_text = user.password
    assert hash_text
    meta = (await client.get(f"{API}/resources")).text
    assert "password" not in meta.replace("set_password", "")
    for uri in (f"{API}/resources/auth.User", f"{API}/resources/auth.User/{user.id}"):
        reply = await client.get(uri)
        assert reply.status == 200, reply.text
        assert "ann" in reply.text and "password" not in reply.text and hash_text not in reply.text
    refused = await client.patch(f"{API}/resources/auth.User/{user.id}", json={"set": {"password": "x"}, "loaded": {"username": "ann"}})
    assert refused.status in (400, 422) and "This field cannot be written." in refused.text, refused.text
    assert (await models["auth.User"].objects.using(db).filter(models["auth.User"].id == user.id).first()).password == hash_text
    # No form carries the hash a new user needs, so the user page cannot create.
    assert (await client.post(f"{API}/resources/auth.User", json={"set": {"username": "bob"}})).status == 403


async def test_a_request_that_searches_sorts_or_filters_by_the_password_hash_never_reaches_it(world):
    site, db, models = world
    client = site.test_client(db, user=SU)
    user = await models["auth.User"].objects.using(db).filter(models["auth.User"].username == "ann").first()
    hash_text = user.password
    for query in ("sort=password", "sort=-password", f"f.password={hash_text}", "f.password:contains=pbkdf2", f"q={hash_text}"):
        reply = await client.get(f"{API}/resources/auth.User?{query}")
        assert hash_text not in reply.text, f"{query}: {reply.text}"
        assert reply.status in (400, 422) or "ann" not in reply.text, f"{query}: {reply.status} {reply.text}"
    exported = await client.get(f"{API}/export/auth.User")
    assert exported.status == 200, exported.text
    assert "ann" in exported.text and "password" not in exported.text.replace("set_password", "") and hash_text not in exported.text


async def test_a_user_page_without_the_password_mark_shows_the_hash_and_a_secret_role_shows_a_star(world):
    _, db, models = world
    user = await models["auth.User"].objects.using(db).filter(models["auth.User"].username == "ann").first()
    plain = admin.Admin(world[0]._registry)
    plain.register(models["auth.User"])
    reply = await plain.test_client(db, user=SU).get(f"{API}/resources/auth.User/{user.id}")
    assert user.password in reply.text, reply.text
    starred = admin.Admin(world[0]._registry)
    starred.register(models["auth.User"], {"field_roles": {"password": "secret"}, "list": {"columns": ["username", "password"]}})
    for uri in (f"{API}/resources/auth.User", f"{API}/resources/auth.User/{user.id}"):
        reply = await starred.test_client(db, user=SU).get(uri)
        assert reply.status == 200 and '"*"' in reply.text and user.password not in reply.text, reply.text
    with pytest.raises(admin.AdminConfigError):
        bad = admin.Admin(world[0]._registry)
        bad.register(models["auth.User"], {"field_roles": {"password": "hidden"}})
        bad.test_client(db, user=SU)


async def test_without_the_user_model_setting_there_are_no_role_or_permission_pages(world, tmp_path, monkeypatch):
    site, db, _ = world
    empty = tmp_path / "empty"
    empty.mkdir()
    monkeypatch.chdir(empty)
    body = (await site.test_client(db, user=SU).get(f"{API}/resources")).json()
    assert [r["name"] for r in body["resources"]] == ["auth.User", "admin.AdminLogEntry"]


async def test_a_user_model_that_is_no_model_of_the_schema_is_a_config_error(world, tmp_path):
    site, db, _ = world
    (tmp_path / "monorm.toml").write_text((tmp_path / "monorm.toml").read_text().replace('"auth.User"', '"auth.Nobody"'))
    with pytest.raises(admin.AdminConfigError, match="user_model.*auth.Nobody"):
        site.test_client(db, user=SU)
