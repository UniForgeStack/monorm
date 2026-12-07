"""The identity of the auth app finds the user in the model that the `user_model` setting names."""

import monorm
from _settings import load_project
from monorm_auth import UserMethods, make_password
from monorm_auth.identity import IDENTITY

SCHEMA = 'model Account {\n  bio String?\n  @@inherit.extends("AbstractUser")\n}\n'


async def test_the_identity_finds_the_user_in_the_model_of_the_user_model_setting(tmp_path):
    registry = monorm.Registry()
    models = load_project(tmp_path, "sqlite", SCHEMA, registry=registry, model_methods={"main.Account": UserMethods})
    settings = tmp_path / "monorm.toml"
    settings.write_text(settings.read_text().replace('user_model = "auth.User"', 'user_model = "main.Account"'))
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    try:
        await db.create_tables()
        (ann,) = await models["Account"].objects.using(db).insert_many([{"username": "ann", "email": "", "password": make_password("pw")}]).returning()
        await models["auth.Role"].objects.using(db).insert_many([{"name": "editor"}])
        found = await IDENTITY.functions["identity.user"](db, {"key": ann.id})
        assert found is not None and found["username"] == "ann"
        reply = await IDENTITY.functions["identity.set_password"](db, {"key": ann.id, "new_password": "a-long-new-password-1"})
        assert reply["changed"] is True
        done = await IDENTITY.functions["identity.sso_login"](db, {"username": "bob", "roles": ["editor"]})
        assert done["created"] is True
        accounts = await models["Account"].objects.using(db).order_by(models["Account"].username)
        assert [a.username for a in accounts] == ["ann", "bob"]
        assert len(await models["AccountRole"].objects.using(db)) == 1
        assert await models["auth.User"].objects.using(db).first() is None
    finally:
        await db.close()
