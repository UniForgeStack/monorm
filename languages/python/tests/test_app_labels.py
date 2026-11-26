"""The label of an app and the identity `label.Model` of its models at run time."""

from pathlib import Path

import pytest

import monorm
from monorm import Registry

PROJECT = 'datasource db {\n  provider = "sqlite"\n}\nimport "app:monorm-auth" (prefix: "auth_")\nmodel Post {\n  id Int @id\n}\n'


def test_an_installed_app_gives_its_models_the_identity_label_name(tmp_path: Path) -> None:
    schema = tmp_path / "schema.prisma"
    schema.write_text(PROJECT)
    registry = Registry()
    models = monorm.load(schema, registry=registry)
    user = models["User"]
    assert (user._meta.name, user._meta.app_label, user._meta.label) == ("User", "auth", "auth.User")
    post = models["Post"]
    assert (post._meta.name, post._meta.app_label, post._meta.label) == ("Post", "", "Post")
    assert registry.get("auth.User") is user
    assert registry.get("User") is user
    with pytest.raises(LookupError):
        registry.get("blog.User")
