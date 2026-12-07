"""The code of an admin error and its class: `AdminConfigError` for the site config, `AdminSettingsError` for the settings."""

import pytest

import monorm
from _settings import load_project
from monorm import admin
from monorm_auth.identity import IDENTITY
from monorm_auth import UserMethods

SECRET = "s" * 40
SCHEMA = """"""


@pytest.fixture
async def world(tmp_path):
    registry = monorm.Registry()
    models = load_project(tmp_path, "sqlite", SCHEMA, registry=registry, model_methods={"auth.User": UserMethods})
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    await db.create_tables()
    yield admin.Admin(registry, identity=IDENTITY), db, models
    await db.close()


async def test_a_wrong_config_raises_a_config_error_with_a_code(world):
    site, _, models = world
    site.register(models["auth.Role"], {"list": {"page_size": 0}})
    with pytest.raises(admin.AdminConfigError, match="Role: list.page_size is 0") as e:
        site.check()
    assert not isinstance(e.value, admin.AdminSettingsError)
    assert e.value.code == "config.invalid_value"


async def test_a_wrong_secret_raises_a_settings_error_with_a_code(world):
    site, db, _ = world
    with pytest.raises(admin.AdminSettingsError) as e:
        await site.test_client(db, secret="short").get("/admin/api/me")
    assert e.value.code.startswith("settings.")
    assert isinstance(e.value, admin.AdminConfigError)


async def test_a_settings_key_that_does_not_exist_has_its_own_code(world):
    site, db, _ = world
    with pytest.raises(admin.AdminSettingsError) as e:
        await site.test_client(db, secret=SECRET, settings={"nope": 1}).get("/admin/api/me")
    assert e.value.code == "settings.unknown_key"


async def test_a_login_client_without_an_identity_raises_a_settings_error(world):
    _, db, _ = world
    bare = admin.Admin(world[0]._registry)
    with pytest.raises(admin.AdminSettingsError, match="identity") as e:
        bare.test_client(db, secret=SECRET)
    assert e.value.code == "settings.identity"


async def test_set_password_without_an_identity_raises_a_config_error(world):
    _, db, models = world
    bare = admin.Admin(world[0]._registry)
    bare.register(models["auth.User"], {"set_password": True})
    with pytest.raises(admin.AdminConfigError, match="set_password needs an identity") as e:
        bare.test_client(db, user={"key": 1, "username": "ann", "is_superuser": True})
    assert e.value.code == "config.missing_identity"


async def test_an_identity_function_with_a_foreign_name_raises_a_config_error(world):
    bare = admin.Admin(world[0]._registry, identity=admin.AdminIdentity(functions={"auth.user": lambda database, args: None}))
    with pytest.raises(admin.AdminConfigError, match="identity has no function .auth.user.") as e:
        bare.check()
    assert e.value.code == "config.invalid_identity"
