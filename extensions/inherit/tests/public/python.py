"""`model_for` and the expanded models from the schema language to the database; needs the `monorm-inherit` package."""

import asyncio
from pathlib import Path

import monorm
from monorm_inherit import model_for

ROOT = Path(__file__).parent.parent
FIXTURE = ROOT.joinpath("fixtures/schema.prisma").read_text()


async def run(provider: str, url: str) -> None:
    registry = monorm.Registry()
    models = monorm.loads(FIXTURE, database={"provider": provider}, registry=registry)
    assert sorted(models) == ["main.Admin", "main.AdminTeam", "main.MyUser", "main.Role", "main.Team", "main.UserTeam"], sorted(models)
    MyUser, Admin, Role = models["MyUser"], models["Admin"], models["Role"]
    Team, UserTeam, AdminTeam = models["Team"], models["UserTeam"], models["AdminTeam"]
    assert model_for("main.User", registry) is MyUser
    assert model_for("main.Admin", registry) is Admin
    assert model_for("main.Role", registry) is Role
    assert list(MyUser._meta.fields)[:4] == ["id", "email", "created_at", "bio"]
    db = await monorm.connect(url, registry=registry, default=False)
    await db.drop_tables()
    await db.create_tables()
    try:
        User = model_for("main.User", registry)
        (user,) = await User.objects.using(db).insert_many([{"email": "a@b.c", "bio": "hi"}]).returning()
        (admin,) = await Admin.objects.using(db).insert_many([{"email": "x@y.z"}]).returning()
        assert user.email == "a@b.c" and user.bio == "hi" and user.created_at is not None
        assert admin.level == 1
        await Role.objects.using(db).insert_many(
            [{"name": "staff", "user_roles_id": user.pk}, {"name": "root", "admin_roles_id": admin.pk}]
        )
        assert [r.name for r in await user.roles.using(db).all()] == ["staff"]
        assert [r.name for r in await admin.roles.using(db).all()] == ["root"]
        teams = await Team.objects.using(db).insert_many([{"name": "ops"}, {"name": "dev"}, {"name": "qa"}]).returning()
        await UserTeam.objects.using(db).insert_many(
            [{"user_id": user.pk, "team_id": teams[0].pk}, {"user_id": user.pk, "team_id": teams[1].pk}]
        )
        await AdminTeam.objects.using(db).insert_many([{"admin_id": admin.pk, "team_id": teams[2].pk}])
        assert sorted(t.name for t in await user.teams.using(db).all()) == ["dev", "ops"]
        assert [t.name for t in await admin.teams.using(db).all()] == ["qa"]
        # a linked relation of the abstract base resolves its hops on each child
        (loaded,) = await User.objects.using(db).load(User.squads)
        assert sorted(t.name for t in loaded.squads) == ["dev", "ops"]
        (loaded,) = await Admin.objects.using(db).load(Admin.squads)
        assert [t.name for t in loaded.squads] == ["qa"]
        assert [u.email for u in await User.objects.using(db).filter(User.squads.name == "ops")] == ["a@b.c"]
        assert await Admin.objects.using(db).filter(Admin.squads.name == "ops").count() == 0
        assert [u.email for u in await teams[0].user_teams.using(db).all()] == ["a@b.c"]
        assert [a.email for a in await teams[2].admin_teams.using(db).all()] == ["x@y.z"]
    finally:
        await db.close()


def unknown_models() -> None:
    """A model-name argument that names no model fails at the name, one case for each kind."""
    for attribute, position in (("@@inherit.override(\"Nope\")", "3:21"), ("...Nope", "3:2"), ("...B\n ...Nope", "4:2")):
        try:
            monorm.loads(f"model A {{\n id Int @id\n {attribute}\n}}\nmodel B {{\n @@inherit.abstract\n}}\n", registry=monorm.Registry())
        except monorm.SchemaError as e:
            assert f":{position}: unknown model Nope" in str(e), (attribute, str(e))
        else:
            raise AssertionError(f"{attribute} must fail")


def spread_errors() -> None:
    """A spread that cannot work, and the attribute form, fail at the line."""
    for lines, message in (
        ("...Plain", ":3:2: ...main.Plain: `main.Plain` is not abstract; use `@@inherit.override(\"main.Plain\")`"),
        ("...Address", ":3:2: model A: `...Address`: Address is a type or an enum; a spread of one in a model is not supported yet"),
        ("@@inherit.extends([Plain, \"Other\"])", ":3:2: model A: @@inherit.extends is not written as an attribute; write the lines `...Plain` and `...Other`"),
    ):
        try:
            monorm.loads(f"model A {{\n id Int @id\n {lines}\n}}\nmodel Plain {{\n id Int @id\n}}\ntype Address {{\n city String\n}}\n", registry=monorm.Registry())
        except monorm.SchemaError as e:
            assert message in str(e), (lines, str(e))
        else:
            raise AssertionError(f"{lines} must fail")


def spread_place() -> None:
    """The base columns come first in spread order, from any place in the model and through a base that spreads another."""
    bases = "model Root {\n a Int\n @@inherit.abstract\n}\nmodel Mid {\n b Int\n ...Root\n @@inherit.abstract\n}\nmodel Other {\n c Int\n @@inherit.abstract\n}\n"
    for body in ("...Mid\n ...Other\n id Int @id\n d Int", "id Int @id\n ...Mid\n d Int\n ...Other", "id Int @id\n d Int\n ...Mid\n ...Other"):
        models = monorm.loads(f"{bases}model A {{\n {body}\n}}\n", registry=monorm.Registry())
        assert list(models["A"]._meta.fields) == ["a", "b", "c", "id", "d"], (body, list(models["A"]._meta.fields))


unknown_models()
spread_place()
spread_errors()
asyncio.run(run("sqlite", "sqlite://:memory:"))
print("inherit python ok")
