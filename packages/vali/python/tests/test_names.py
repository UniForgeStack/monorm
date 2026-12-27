"""A type with the name of a built-in type, next to the built-in one."""

from __future__ import annotations

import datetime
import json
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
from conftest import Generate, command, write

import vali

CASES = json.loads((Path(__file__).parents[2] / "cases/names.json").read_text())
SCHEMA = "\n".join(CASES["schema"]) + "\n"
SETTINGS = f"std = {{ exclude = {CASES['exclude']} }}"

USE = '''
import datetime
import decimal
import uuid
from typing import Any, Literal, assert_type

from types_module import Both, Bytes, Date, Decimal, Duration, Json, Map, Omit, Partial, Pick, Rules, Smaller, Time, Uuid


def use(both: Both, rules: Rules, smaller: Smaller) -> None:
    assert_type(both.myDate, Date)
    assert_type(both.myTime, Time)
    assert_type(both.myDuration, Duration)
    assert_type(both.myUuid, Literal["a", "b"])
    assert_type(both.myJson, Json)
    assert_type(both.myDecimal, Decimal)
    assert_type(both.myBytes, Date | Pick)
    assert_type(both.myPartial, Partial)
    assert_type(both.myOmit, Omit)
    assert_type(both.myMap, Map)
    assert_type(both.stdDateTime, datetime.datetime)
    assert_type(both.stdDate, datetime.date)
    assert_type(both.stdTime, datetime.time)
    assert_type(both.stdDuration, datetime.timedelta)
    assert_type(both.stdUuid, uuid.UUID)
    assert_type(both.stdJson, Any)
    assert_type(both.stdDecimal, decimal.Decimal)
    assert_type(both.stdBytes, bytes)
    assert_type(both.stdMap, dict[str, Map])
    assert_type(rules.days, list[Date])
    Rules(day=datetime.date(2026, 1, 1), days=[Date(year=1)])
    Rules(day=Date(year=1))  # type: ignore[arg-type]
    other: tuple[Bytes, Uuid] = (Date(year=1), "a")
    print(other, smaller.year)
'''


@pytest.mark.parametrize("checker", [["mypy", "--strict"], ["pyright"]], ids=["mypy", "pyright"])
def test_the_type_checkers_see_both_meanings(tmp_path: Path, checker: list[str]) -> None:
    write(tmp_path, SCHEMA, settings=SETTINGS)
    (tmp_path / "use.py").write_text(USE)
    (tmp_path / "pyrightconfig.json").write_text('{"typeCheckingMode": "strict", "reportUnnecessaryTypeIgnoreComment": true}')
    ran = subprocess.run([sys.executable, "-m", *checker, "types_module.py", "use.py"], cwd=tmp_path, capture_output=True, text=True)
    assert ran.returncode == 0, ran.stdout + ran.stderr


def test_the_json_schema_has_both_meanings(generate: Generate) -> None:
    schema, _ = generate(SCHEMA, settings=SETTINGS).Both.json_schema()
    fields: dict[str, Any] = schema["$defs"]["Both"]["properties"]
    for name in CASES["exclude"]:
        assert fields[f"my{name}"] == {"$ref": f"#/$defs/{name}"}
        assert name in schema["$defs"]
        assert "$ref" not in fields.get(f"std{name}", {})
    assert fields["stdMap"] == {"type": "object", "additionalProperties": {"$ref": "#/$defs/Map"}}
    assert fields["stdDate"]["format"] == "date"


def test_a_field_has_the_value_of_its_type(generate: Generate) -> None:
    module = generate(SCHEMA, settings=SETTINGS)
    rules = module.Rules.parse_json(CASES["cases"][4]["input"])
    assert type(rules.day) is datetime.date and type(rules.days[0]) is module.Date
    assert type(module.Rules(day=rules.day).at) is datetime.datetime


def test_a_module_reads_its_schema_with_its_own_names() -> None:
    class Date(vali.Object):
        __slots__ = ("year",)

    source = "type Date {\n  year Int\n}\n"
    # `Later` is a name that a later version has and this one has not.
    vali.Module(format=1, mode="strict", imports=["DateTime", "Later"], classes=[Date], schema=source)
    for imports in (None, ["Date"]):
        with pytest.raises(ValueError, match="built in"):
            vali.Module(format=1, mode="strict", imports=imports, classes=[Date], schema=source)


def test_generate_gives_the_place_of_a_collision(tmp_path: Path) -> None:
    path = write(tmp_path, "type Date {\n  year Int\n}\n", settings="std = { import = false }")
    assert "    imports=[],\n" in path.read_text()
    settings = tmp_path / "vali.toml"
    settings.write_text(settings.read_text().replace("std = { import = false }", ""))
    ran = command(tmp_path, "generate")
    assert ran.returncode != 0 and ran.stderr.startswith("types.vali.prisma:1:1: Date is declared twice"), ran.stderr
    assert "std.exclude" in ran.stderr
