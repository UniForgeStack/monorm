"""The schema and settings forms that the `[database]` and `[apps]` tables replaced are errors with a message that names the new form."""

import pytest

import monorm
from monorm import Registry

DATABASE = '[database]\nprovider = "sqlite"\n\n'
MODEL = "model Order {\n  id BigInt @id\n}\n"


def load(tmp_path, schema, settings):
    (tmp_path / "schema.prisma").write_text(schema)
    (tmp_path / "monorm.toml").write_text(settings)
    return monorm.load(tmp_path / "monorm.toml", registry=Registry())


def test_a_datasource_block_is_an_error_that_names_the_database_table(tmp_path):
    schema = 'datasource db {\n  provider = "sqlite"\n}\n' + MODEL
    with pytest.raises(monorm.SchemaError, match=r"datasource is not a schema block; put provider and the other keys under \[database\] in monorm.toml"):
        load(tmp_path, schema, DATABASE + '[apps]\nmain = "schema.prisma"\n')


def test_the_schema_key_of_the_settings_is_an_error_that_names_apps(tmp_path):
    with pytest.raises(monorm.SchemaError, match=r'`schema` is not a setting; list the schema file under \[apps\], e.g. main = "schema.prisma"'):
        load(tmp_path, MODEL, 'schema = "schema.prisma"\n\n' + DATABASE)


def test_the_import_options_prefix_and_managed_are_errors_that_name_the_apps_entry(tmp_path):
    (tmp_path / "part.prisma").write_text("")
    for options in ('prefix: "x_"', "managed: false"):
        with pytest.raises(monorm.SchemaError, match=r"import options prefix: and managed: are gone; set `prefix` or `managed` in the \[apps\] entry"):
            load(tmp_path, f'import "part.prisma" ({options})\n' + MODEL, DATABASE + '[apps]\nmain = "schema.prisma"\n')


def test_an_app_import_in_a_schema_file_is_an_error_that_names_the_apps_entry(tmp_path):
    with pytest.raises(monorm.SchemaError, match=r'an import only adds a part file of this app; list the app in \[apps\], e.g. monorm-auth = "app:monorm-auth"'):
        load(tmp_path, 'import "app:monorm-auth"\n' + MODEL, DATABASE + '[apps]\nmain = "schema.prisma"\n')
