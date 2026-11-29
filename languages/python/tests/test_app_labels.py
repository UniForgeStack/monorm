"""The label of an app and the identity `label.Model` of its models at run time."""

from pathlib import Path

import pytest

import monorm
from monorm import Registry

SETTINGS = '[database]\nprovider = "sqlite"\n[apps]\nmain = "schema.prisma"\nauth = "app:monorm-auth"\n'
POST = "model Post {\n  id Int @id\n}\n"


def project(root: Path) -> Path:
    (root / "schema.prisma").write_text(POST)
    (root / "monorm.toml").write_text(SETTINGS)
    return root / "monorm.toml"


def test_an_installed_app_gives_its_models_the_identity_label_name(tmp_path: Path) -> None:
    schema = project(tmp_path)
    registry = Registry()
    models = monorm.load(schema, registry=registry)
    user = models["auth.User"]
    assert (user._meta.name, user._meta.app_label, user._meta.label) == ("User", "auth", "auth.User")
    post = models["main.Post"]
    assert (post._meta.name, post._meta.app_label, post._meta.label) == ("Post", "main", "main.Post")
    assert registry.get("auth.User") is user
    assert registry.get("main.Post") is post
    with pytest.raises(LookupError):
        registry.get("User")
    with pytest.raises(LookupError):
        registry.get("Post")
    with pytest.raises(LookupError):
        registry.get("blog.User")


async def test_a_labelled_model_reads_and_writes_through_its_identity(tmp_path: Path) -> None:
    schema = project(tmp_path)
    registry = Registry()
    models = monorm.load(schema, registry=registry)
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    try:
        await db.create_tables()
        role, permission, link = models["auth.Role"], models["auth.Permission"], models["auth.RolePermission"]
        await role.objects.using(db).insert_many([{"id": 1, "name": "editor"}, {"id": 2, "name": "viewer"}])
        await permission.objects.using(db).insert_many([{"id": 1, "label": "blog", "codename": "edit", "name": "Edit"}])
        await link.objects.using(db).insert_many([{"role_id": 1, "permission_id": 1}])
        names = [r.name async for r in role.objects.using(db).filter(role.name != "viewer").order_by(role.id)]
        assert names == ["editor"]
        loaded = [r async for r in role.objects.using(db).load(role.permissions).order_by(role.id)]
        assert [[p.codename for p in r.permissions.cached] for r in loaded] == [["edit"], []]
        assert await models["main.Post"].objects.using(db).count() == 0
    finally:
        await db.close()
