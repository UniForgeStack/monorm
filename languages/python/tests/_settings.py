"""A `monorm.toml` text for a test project: a `[database]` table and, when given, an `[apps]` table."""

import json


def _value(v):
    if isinstance(v, dict):
        return "{ " + ", ".join(f"{k} = {_value(x)}" for k, x in v.items()) + " }"
    return json.dumps(v)


def settings_toml(database=None, apps=None):
    text = ""
    if database:
        text += "[database]\n" + "".join(f"{k} = {_value(v)}\n" for k, v in database.items())
    if apps:
        text += "[apps]\n" + "".join(f"{k} = {json.dumps(v)}\n" for k, v in apps.items())
    return text


INSTALLED = {"auth": "app:monorm-auth", "admin": "app:monorm-admin"}


def plain(models):
    """The models of the app `main` by plain name; the models of the other apps keep their `label.Model` identity."""
    return {key.removeprefix("main."): model for key, model in models.items()}


def load_project(root, provider, schema="", *, apps=("auth", "admin"), **options):
    """Write a project (`main` with `schema`, plus the installed `apps`) under `root` and load it."""
    import monorm

    entries = {"main": "schema.prisma"} | {label: INSTALLED[label] for label in apps}
    (root / "schema.prisma").write_text(schema)
    (root / "monorm.toml").write_text(settings_toml({"provider": provider}, entries))
    return plain(monorm.load(root / "monorm.toml", **options))
