from __future__ import annotations

import json
import math
from datetime import date, datetime, time, timedelta, timezone
from decimal import Decimal
from types import ModuleType
from typing import Any
from uuid import UUID

import pytest
from conftest import Generate

from vali import ValidationError

UTC = timezone.utc
PLUS_TWO = timezone(timedelta(hours=2))
SCALARS = ["Int", "BigInt", "Float", "Decimal", "Boolean", "String", "DateTime", "Date", "Time", "Duration", "Uuid", "Bytes", "Json"]


@pytest.fixture(scope="module")
def m(generate: Generate) -> ModuleType:
    return generate("\n".join(f"type {name}Box {{\n  v {name}\n  many {name}[] @optional\n}}\n" for name in SCALARS))


# The type, the value of Python, and the JSON of it.
VALUES: list[tuple[str, Any, Any]] = [
    ("Int", -5, -5),
    ("BigInt", 2**63 - 1, None),
    ("Float", 1.5, 1.5),
    ("Decimal", Decimal("1.50"), "1.50"),
    ("Decimal", Decimal("-12345678901234567890.123456789"), "-12345678901234567890.123456789"),
    ("Boolean", True, True),
    ("String", "né\n\"", "né\n\""),
    ("DateTime", datetime(2026, 1, 2, 3, 4, 5, 678901, UTC), None),
    ("Date", date(2026, 1, 2), "2026-01-02"),
    ("Time", time(9, 30, 1, 5), None),
    ("Duration", timedelta(days=-2, seconds=3, microseconds=4), None),
    ("Duration", timedelta(hours=1), None),
    ("Uuid", UUID("12345678-1234-5678-1234-567812345678"), "12345678-1234-5678-1234-567812345678"),
    ("Bytes", b"\x00\xffab", "AP9hYg=="),
    ("Json", {"a": [1, 2.5, None, True, "x", {}]}, {"a": [1, 2.5, None, True, "x", {}]}),
]


@pytest.mark.parametrize(("name", "value", "written"), VALUES)
@pytest.mark.parametrize("mode", ["strict", "lax"])
def test_a_scalar_goes_through_each_function(m: ModuleType, name: str, value: Any, written: Any, mode: Any) -> None:
    box = getattr(m, f"{name}Box")
    made = box.parse({"v": value, "many": [value, value]}, mode=mode)
    assert made.v == value and type(made.v) is type(value) and made.many == [value, value]
    dumped = made.dump()
    assert dumped == {"v": value, "many": [value, value]} and type(dumped["v"]) is type(value)
    assert box.parse(dumped, mode=mode) == made
    text = made.dump_json()
    assert box.parse_json(text, mode=mode) == made == box.parse_json(text.decode(), mode=mode)
    if written is not None:
        assert json.loads(text)["v"] == written


def codes(run: Any, *arguments: Any, **options: Any) -> list[tuple[Any, str]]:
    with pytest.raises(ValidationError) as caught:
        run(*arguments, **options)
    return [(issue.path, issue.code) for issue in caught.value.issues]


@pytest.mark.parametrize(
    ("name", "value"),
    [
        ("Int", True),
        ("Int", 1.5),
        ("Int", 2**63),
        ("BigInt", 2**63),
        ("Float", math.nan),
        ("Float", math.inf),
        ("Float", True),
        ("Float", 10**400),
        ("Decimal", Decimal("NaN")),
        ("Decimal", Decimal("-Infinity")),
        ("Boolean", 1),
        ("String", b"a"),
        ("DateTime", datetime(2026, 1, 2)),
        ("DateTime", date(2026, 1, 2)),
        ("Date", datetime(2026, 1, 2, tzinfo=UTC)),
        ("Time", time(9, 30, tzinfo=UTC)),
        ("Duration", timedelta.max),
        ("Uuid", 5),
        ("Bytes", bytearray(b"a")),
        ("Json", {1: 2}),
        ("Json", object()),
        ("Json", math.nan),
    ],
)
def test_a_value_that_does_not_fit_is_an_issue(m: ModuleType, name: str, value: Any) -> None:
    box = getattr(m, f"{name}Box")
    for run in (lambda: box.parse({"v": value}), lambda: box(v=value).dump(), lambda: box(v=value).dump_json()):
        assert codes(run) == [(("v",), "type")]


def test_an_int_that_python_does_not_write_is_an_issue(m: ModuleType) -> None:
    for name in ("Int", "BigInt", "Float", "Json"):
        assert codes(getattr(m, f"{name}Box").parse, {"v": 10**5000}) == [(("v",), "type")]


def test_an_int_is_a_float_and_a_decimal(m: ModuleType) -> None:
    assert type(m.FloatBox.parse({"v": 2}).v) is float
    assert m.DecimalBox.parse({"v": 2}).v == Decimal(2)


def test_an_aware_datetime_becomes_utc(m: ModuleType) -> None:
    made = m.DateTimeBox.parse({"v": datetime(2026, 1, 1, 1, tzinfo=PLUS_TWO)})
    assert made.v == datetime(2025, 12, 31, 23, tzinfo=UTC) and made.v.tzinfo is UTC


@pytest.mark.parametrize("text", ["9999-12-31T23:59:59-01:00", "0001-01-01T00:00:00+01:00", "0000-01-01T00:00:00Z", "2016-12-31T23:59:60Z"])
def test_an_instant_that_python_cannot_hold_is_an_issue(m: ModuleType, text: str) -> None:
    assert codes(m.DateTimeBox.parse, {"v": text}) == codes(m.DateTimeBox.parse_json, json.dumps({"v": text})) == [(("v",), "type")]


def test_other_texts_that_python_cannot_hold_are_issues(m: ModuleType) -> None:
    assert codes(m.DateBox.parse, {"v": "0000-01-01"}) == [(("v",), "type")]
    assert codes(m.TimeBox.parse, {"v": "23:59:60"}) == [(("v",), "type")]
    assert codes(m.DecimalBox.parse, {"v": "1e9999999999999999999"}) == [(("v",), "type")]
    assert codes(m.DateTimeBox.parse, {"v": datetime.min.replace(tzinfo=PLUS_TWO)}) == [(("v",), "type")]


@pytest.mark.parametrize("text", ["1e400", "1E+3", "0.000", "-0"])
def test_a_decimal_keeps_its_value(m: ModuleType, text: str) -> None:
    made = m.DecimalBox.parse({"v": Decimal(text)})
    assert made.v == Decimal(text)
    assert m.DecimalBox.parse_json(made.dump_json()) == made


def test_a_subclass_of_a_scalar_is_that_scalar(m: ModuleType) -> None:
    class Text(str): ...

    class Whole(int): ...

    assert type(m.StringBox.parse({"v": Text("a")}).v) is str
    assert type(m.IntBox.parse({"v": Whole(3)}).v) is int
