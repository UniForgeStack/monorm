from __future__ import annotations

import keyword
import re
import subprocess
import sys
from pathlib import Path

import pytest
from conftest import Generate, command, write

SOURCE = Path(__file__).parents[4] / "crates/vali/src/codegen"

ALL = '''
enum Role {
  admin
  title
}

type Status = "active" | "off"

type Sku = String @pattern("^[A-Z]+-[0-9]+$")

type Grid = Float?[][]

/// Each pet, with """ and \\
type Pet = Cat | Dog

/// Ends with a quote "
type Cat {
  /// Ends with a backslash \\
  kind  "cat"
  lives Int @default(9)
}

type Dog {
  kind "dog"
}

type User {
  name    String
  date    Date
  time    Time?
  str     String?     @optional
  int     Int         @default(3)
  list    String[]
  bool    Boolean     @default(true)
  float   Float       @default(1.5)
  bytes   Bytes?
  dict    Json
  type    Uuid
  object  BigInt      @default(5)
  day     Date        @default(now())
  made    DateTime    @default(now())
  wait    Duration    @default("PT1M")
  price   Decimal     @default(1.50)
  role    Role        @default(admin)
  status  Status      @default("active")
  pets    Pet[]       @default([])
  best    Pet?        @optional
  tuple   Date[]      @optional
  sku     Sku         @default("A-1")
  grid    Grid        @default([])
}
'''

HOOKED = '''
type User {
  name String  @hook("noReservedName")
  note String? @optional @hook("noReservedName")
  tags String[] @hook("goodTags")
  @@hook("goodUser")
}
'''

HOOKS = '''
from collections.abc import Iterator

from types_module import GoodTagsHook, GoodUserHook, NoReservedNameHook, User

import vali


def no_reserved_name(name: str, context: object) -> list[vali.Issue] | None:
    return None


def good_tags(tags: list[str], context: object) -> None:
    return None


def good_user(user: User, context: object) -> Iterator[vali.Issue]:
    yield vali.Issue(("name",), "x", {}, user.name)


_1: NoReservedNameHook = no_reserved_name
_2: GoodTagsHook = good_tags
_3: GoodUserHook = good_user
User.parse({}, context=3)
'''

USE = '''
from datetime import date, datetime
from decimal import Decimal
from typing import Any, assert_type
from uuid import UUID

import vali
from types_module import Cat, Dog, Grid, GridType, Pet, PetType, Role, RoleType, Sku, SkuType, Status, StatusType, User, __types__
from vali import UNSET, ValidationError


class Admin(User):
    __slots__ = ()


def use(user: User, pet: Pet) -> None:
    assert_type(user.name, str)
    assert_type(user.date, date)
    assert_type(user.made, datetime)
    assert_type(user.price, Decimal)
    assert_type(user.int, int)
    assert_type(user.type, UUID)
    assert_type(user.list, list[str])
    assert_type(user.bytes, bytes | None)
    assert_type(user.pets, list[Cat | Dog])
    if user.str is not UNSET:
        assert_type(user.str, str | None)
    if user.tuple is not UNSET:
        assert_type(user.tuple, list[date])
    if pet.kind == "cat":
        assert_type(pet, Cat)
    assert_type(User.parse({}), User)
    assert_type(Admin.parse_json(b"", mode="lax", shape_only=True), Admin)
    assert_type(user.dump(), dict[str, Any])
    assert_type(user.dump_json(), bytes)
    assert_type(RoleType.parse("admin"), Role)
    status: Status = StatusType.parse("off")
    StatusType.dump(status)
    found: Pet = PetType.parse(pet)
    PetType.dump_json(found)
    sku: Sku = SkuType.parse("ABC-1")
    assert_type(sku, str)
    assert_type(user.sku, str)
    grid: Grid = GridType.parse([[1.5, None]])
    assert_type(grid, list[list[float | None]])
    GridType.dump_json(grid)
    schema, gaps = PetType.json_schema()
    assert_type(schema, dict[str, Any])
    assert_type(gaps, list[vali.Gap])
    assert_type(__types__["User"], vali.Type[Any])
    try:
        Cat(lives=3)
    except ValidationError as error:
        assert_type(error.issues[0].path, tuple[str | int, ...])
        assert_type(error.issues[0].code, str)


def wrong(user: User) -> None:
    grid: Grid = [["a"]]  # type: ignore[list-item]
    Cat(lives="3")  # type: ignore[arg-type]
    Cat(kind="dog")  # type: ignore[arg-type]
    User(name="a")  # type: ignore[call-arg]
    user.name = 5  # type: ignore[assignment]
    User.parse({}, mode="loose")  # type: ignore[arg-type]
'''


@pytest.mark.parametrize("checker", [["mypy", "--strict"], ["pyright"]], ids=["mypy", "pyright"])
def test_the_type_checkers_accept_a_module_and_its_use(tmp_path: Path, checker: list[str]) -> None:
    write(tmp_path, ALL)
    (tmp_path / "use.py").write_text(USE)
    # The unused-ignore check makes each `type: ignore` of a wrong call a test too.
    (tmp_path / "pyrightconfig.json").write_text('{"typeCheckingMode": "strict", "reportUnnecessaryTypeIgnoreComment": true}')
    ran = subprocess.run([sys.executable, "-m", *checker, "types_module.py", "use.py"], cwd=tmp_path, capture_output=True, text=True)
    assert ran.returncode == 0, ran.stdout + ran.stderr


@pytest.mark.parametrize("checker", [["mypy", "--strict"], ["pyright"]], ids=["mypy", "pyright"])
def test_the_type_checkers_check_the_hooks(tmp_path: Path, checker: list[str]) -> None:
    write(tmp_path, HOOKED, hooks="app_hooks")
    (tmp_path / "pyrightconfig.json").write_text('{"typeCheckingMode": "strict"}')

    def check(hooks: str) -> str:
        (tmp_path / "app_hooks.py").write_text(hooks)
        ran = subprocess.run([sys.executable, "-m", *checker, "types_module.py", "app_hooks.py"], cwd=tmp_path, capture_output=True, text=True)
        assert (ran.returncode == 0) == (hooks == HOOKS), ran.stdout + ran.stderr
        return ran.stdout

    check(HOOKS)
    # Without the lines that name the types, so only the generated module can have the error.
    alone = HOOKS.split("_1:")[0].replace("GoodTagsHook, GoodUserHook, NoReservedNameHook, ", "")
    for right, wrong in (
        ("name: str,", "name: int,"),
        ("user: User, context: object", "user: User"),
        ("def good_tags", "async def good_tags"),
        ("def good_tags", "def other_tags"),
    ):
        assert right in alone
        assert "types_module.py" in check(alone.replace(right, wrong))


def test_generate_and_check(tmp_path: Path) -> None:
    path = write(tmp_path, ALL)
    text = path.read_text()
    assert text.endswith("\n") and not text.endswith("\n\n")
    assert command(tmp_path, "generate", "--check").returncode == 0
    write(tmp_path, ALL)
    assert path.read_text() == text
    path.write_text("old")
    ran = command(tmp_path, "generate", "--check")
    assert ran.returncode == 1 and path.read_text() == "old"
    (tmp_path / "vali.toml").rename(tmp_path / "other.toml")
    assert command(tmp_path, "generate").returncode != 0
    assert command(tmp_path, "generate", "--settings", "other.toml").returncode == 0
    assert path.read_text() == text


def test_json_schema_of_an_unknown_target(generate: Generate) -> None:
    user = generate("type User {\n  name String\n}\n").User
    assert "definitions" in user.json_schema(target="draft-07")[0]
    with pytest.raises(ValueError, match="`draft-2020-12` and `draft-07`"):
        user.json_schema(target="draft-04")


def test_json_schema_command(tmp_path: Path) -> None:
    write(tmp_path, ALL)
    ran = command(tmp_path, "json-schema", "User")
    assert ran.returncode == 0 and ran.stdout.startswith("{") and ran.stdout.endswith("}\n")
    assert command(tmp_path, "json-schema", "User", "--output-mode").stdout != ran.stdout
    assert command(tmp_path, "json-schema", "Nobody").returncode != 0
    assert '"definitions"' in command(tmp_path, "json-schema", "User", "--target", "draft-07").stdout
    refused = command(tmp_path, "json-schema", "User", "--target", "draft-04")
    assert refused.returncode != 0 and "`draft-2020-12` and `draft-07`" in refused.stderr


def test_an_error_of_the_schema_has_its_place(tmp_path: Path) -> None:
    write(tmp_path, ALL)
    (tmp_path / "types.vali.prisma").write_text("type User {\n  name Text\n}\n")
    ran = command(tmp_path, "generate")
    assert ran.returncode != 0 and ran.stdout == ""
    assert re.match(r"types\.vali\.prisma:2:\d+: ", ran.stderr), ran.stderr
    (tmp_path / "types.vali.prisma").write_text("type User {\n  class String\n}\n")
    ran = command(tmp_path, "generate")
    assert ran.returncode != 0 and "User" in ran.stderr and "class" in ran.stderr


def test_the_examples_of_the_readme_run(tmp_path: Path) -> None:
    text = (Path(__file__).parents[2] / "README.md").read_text()
    [schema, *_], [settings], examples = (re.findall(rf"```{language}\n(.*?)```", text, re.S) for language in ("prisma", "toml", "python"))
    (tmp_path / "shop.vali.prisma").write_text(schema)
    (tmp_path / "vali.toml").write_text(settings)
    (tmp_path / "app").mkdir()
    (tmp_path / "src").mkdir()
    [hooks] = [example for example in examples if example.startswith("# app/hooks.py\n")]
    examples.remove(hooks)
    (tmp_path / "app" / "hooks.py").write_text(hooks)
    assert command(tmp_path, "generate").returncode == 0
    ran = subprocess.run([sys.executable, "-c", "\n".join(examples)], cwd=tmp_path, capture_output=True, text=True)
    assert ran.returncode == 0, ran.stderr


def names(source: str, constant: str) -> set[str]:
    found = re.search(rf"const {constant}: \[&str; \d+\] = \[(.*?)\];", source, re.S)
    assert found, constant
    return set(re.findall(r'"([^"]+)"', found[1]))


def test_the_name_lists_of_the_generator_match_python() -> None:
    source = (SOURCE / "python.rs").read_text()
    assert names(source, "KEYWORDS") >= set(keyword.kwlist)
    assert names(source, "STR_METHODS") >= {name for name in dir(str) if not name.startswith("_")}
