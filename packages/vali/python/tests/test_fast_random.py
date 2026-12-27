"""The fast path and the full check give the same result for random schemas and random inputs."""

from __future__ import annotations

import copy
import datetime as dt
import json
import random
import uuid
from collections.abc import Callable
from dataclasses import dataclass, field
from decimal import Decimal
from types import ModuleType
from typing import Any

import pytest
from conftest import Generate
from test_fast import Text, Whole, needs_fast, result
from vali import UNSET
from vali._native import fast

pytestmark = needs_fast

UTC = dt.timezone.utc
ID = "abcdef78-1234-5678-1234-567812345678"

# For each type: the JSON values, the Python values that `parse` also takes, the rules and the defaults.
SCALARS: dict[str, tuple[list[Any], list[Any], list[str], list[str]]] = {
    "Int": ([0, 1, -4, 9, 2**31 - 1], [], ["@range(-5, 9)", "@range(min: 1)"], ["3"]),
    "BigInt": ([0, 7, 2**53 + 1, -(2**63)], [], ["@range(max: 100)"], ["3"]),
    "Float": ([0.5, -0.0, 2, 1e300, 1e-7, 123456.789], [], ["@range(max: 2.5)"], ["1.5", "2"]),
    "Decimal": (["1.5", "-0", "1.50", 3, "1000"], [Decimal("1.5"), Decimal("1E+3"), Decimal("-0.00")], ["@range(min: 1)"], ["1.50"]),
    "Boolean": ([True, False], [], [], ["true"]),
    "String": (["", "a", " aB ", "ÀÉ x", "👍", "İ", 'q"\n'], [], ["@length(1, 3)", "@trim", "@lower", '@pattern("^[a-z ]*$")', "@trim @lower @length(max: 2)"], ['"a"']),
    "DateTime": (["2026-01-02T03:04:05.678Z", "2026-01-01T01:00:00+02:00"], [dt.datetime(2026, 1, 2, 3, 4, 5, 678901, UTC), dt.datetime(2026, 1, 2, tzinfo=dt.timezone(dt.timedelta(hours=2)))], [], ['"2026-01-02T00:00:00Z"']),
    "Date": (["2026-01-02", "0001-01-01"], [dt.date(2026, 1, 2)], [], ['"2026-01-02"']),
    "Time": (["09:30:01.005", "00:00:00"], [dt.time(9, 30, 1, 5000)], [], ['"09:30:00"']),
    "Duration": (["PT1H", "-2 00:00:03.004"], [dt.timedelta(days=-1, microseconds=5)], [], ['"PT1H"']),
    "Uuid": ([ID, ID.upper()], [uuid.UUID(ID)], [], []),
    "Bytes": (["AP9hYg==", ""], [b"", b"a\xff"], [], []),
    "Json": ([None, 1, 2**60, 1.5, "x", [], {"a": [1, {"b": None}], "": 1e30}, [[True]]], [], [], []),
}

NAMED = """
enum Role {
  admin
  guest
}
type Size = "small" | "large"
type Slug = String @trim @length(max: 3)
type Short = Slug
type Small = Int @range(max: 5)
type Grid = Int?[][]
type Slugs = Slug[] @length(max: 2)
type Roles = Role[]
type Prices = Map<Int>
type Moments = Map<Date>[]
"""
# The types of `NAMED`: some correct values, and whether the fast path has them.
VALUES: dict[str, tuple[list[Any], bool]] = {
    "Role": (["admin", "guest"], True),
    "Size": (["small", "large"], True),
    "Slug": (["a", " ab ", "abc"], True),
    "Short": (["a", " ab "], True),
    "Small": ([1, 5, -3], True),
    "Grid": ([[], [[]], [[1, None], [2]]], True),
    "Slugs": ([[], ["a"], [" b ", "c"]], True),
    "Roles": ([[], ["admin", "guest"]], True),
    "Prices": ([{}, {"a": 1}], False),
    "Moments": ([[], [{"a": "2026-01-02"}]], False),
}
ODD: list[Any] = [
    *(None, True, 0, 1, 6, -9, 2**31, 2**63, 10**30, 1.0, 1.5, float("nan"), float("inf"), Whole(1)),
    *("", "1", "true", "abcd", " A", "Admin", "admin", "\ud800", Text("a"), ID.replace("-", ""), "2026-01-02", "2026-01-02T03:04:05", "PT", b"a"),
    *([], [None], [[None]], [1, "a"], ("a",), {}, {"a": 1}, {1: 2}, {"a": object()}, UNSET),
    *(dt.datetime(2026, 1, 2), dt.date(2026, 1, 2), dt.time(1, tzinfo=UTC), dt.timedelta(1), Decimal("NaN"), Decimal("1.5"), uuid.UUID(ID)),
]


@dataclass
class Entry:
    """A field of a random type."""

    name: str
    key: str
    can_be_absent: bool
    value: Callable[[random.Random, int, bool], Any]


@dataclass
class Made:
    name: str
    is_fast: bool = True
    entries: list[Entry] = field(default_factory=list)

    def value(self, rng: random.Random, depth: int, is_json: bool) -> dict[str, Any]:
        out = {entry.key: entry.value(rng, depth, is_json) for entry in self.entries if not entry.can_be_absent or rng.random() < 0.7}
        if rng.random() < 0.2:
            foreign = [] if is_json else [(1, (b"a",)), dt.datetime(2026, 1, 2, tzinfo=UTC), dt.time(1), uuid.UUID(ID), Decimal("NaN"), 10**30, {1}]
            out["unknown"] = rng.choice([None, 1, -1.5, "é", [], [[1], {"a": "b"}], {"a": {"b": [True]}}, *foreign])
        return {key: out[key] for key in rng.sample(list(out), len(out))} if rng.random() < 0.3 else out


def random_schema(rng: random.Random) -> tuple[str, list[Made]]:
    parts = [NAMED]
    types: list[Made] = []
    for number in range(14):
        made = Made(f"T{number}")
        # Some types have a form that only the full check has.
        extra = rng.choice([""] * 9 + ["  @@extra(forbid)\n", "  @@extra(allow)\n", '  @@check(1 == 1, "never")\n'])
        made.is_fast = "allow" not in extra and "check" not in extra
        lines = []
        for index in range(rng.randint(0, 7)):
            line, entry = random_field(rng, made, types, index)
            lines.append(line)
            made.entries.append(entry)
        parts.append(f"type {made.name} {{\n" + "\n".join(lines) + f"\n{extra}}}\n")
        types.append(made)
    return "\n".join(parts), types


def random_field(rng: random.Random, owner: Made, types: list[Made], index: int) -> tuple[str, Entry]:
    rules, defaults = [], []
    kind = rng.choice(["scalar"] * 5 + ["named"] * 3 + ["type"] * 3 + ["self"])
    if kind == "type" and types:
        target = rng.choice(types[-4:])
        ty, owner.is_fast = target.name, owner.is_fast and target.is_fast
        one: Callable[[random.Random, int, bool], Any] = target.value
    elif kind == "self":
        ty, one = owner.name, owner.value
    elif kind == "named":
        ty = rng.choice(list(VALUES))
        values, is_fast = VALUES[ty]
        owner.is_fast &= is_fast
        one = lambda rng, depth, is_json: rng.choice(values)  # noqa: E731
        defaults = ["admin"] if ty == "Role" else ['"small"'] if ty == "Size" else []
    else:
        ty = rng.choice(list(SCALARS))
        texts, objects, all_rules, defaults = SCALARS[ty]
        rules = [rng.choice(all_rules)] if all_rules and rng.random() < 0.5 else []
        one = lambda rng, depth, is_json: rng.choice(texts if is_json else texts + objects)  # noqa: E731
    is_list = ty == owner.name or rng.random() < 0.3
    # `null` is already a value of `Json`.
    item_null, null = ty != "Json" and is_list and rng.random() < 0.3, ty != "Json" and rng.random() < 0.3

    def value(rng: random.Random, depth: int, is_json: bool) -> Any:
        if null and rng.random() < 0.3:
            return None
        if not is_list:
            return one(rng, depth, is_json)
        count = rng.choice([0, 1, 2, 3]) if depth < 4 else 0
        return [None if item_null and rng.random() < 0.3 else one(rng, depth + 1, is_json) for _ in range(count)]

    name, key = f"f{index}", f"f{index}"
    marks = [*rules]
    if is_list and not rules and rng.random() < 0.3:
        marks.append("@length(max: 2)")
    if rng.random() < 0.2:
        key = rng.choice([f"Key{index}", f"é-{index}", f'a "{index}"', f"f{index}x"])
        marks.append(f"@alias({json.dumps(key, ensure_ascii=False)})")
    absent = rng.random()
    if absent < 0.2:
        marks.append("@optional")
    elif absent < 0.6 and is_list and ty != "Json" and "@length(1, 3)" not in rules:
        marks.append("@default([])")
    elif absent < 0.6 and defaults and not rules and not is_list:
        marks.append(f"@default({rng.choice(defaults)})")
    shown = f"{ty}{'?' if item_null else ''}[]" if is_list else ty
    can_be_absent = any(mark.startswith(("@optional", "@default")) for mark in marks)
    return f"  {name} {shown}{'?' if null else ''} {' '.join(marks)}", Entry(name, key, can_be_absent, value)


def places(part: Any) -> list[tuple[Any, Any]]:
    out = []
    for key, item in list(part.items()) if isinstance(part, dict) else enumerate(part):
        out.append((part, key))
        if type(item) in (dict, list):
            out += places(item)
    return out


def spoil(rng: random.Random, data: dict[str, Any], names: list[str]) -> dict[str, Any]:
    data = copy.deepcopy(data)
    found = places(data)
    part, key = rng.choice(found) if found else (data, "none")
    choice = rng.randrange(6)
    if choice == 0:
        part.pop(key, None) if isinstance(part, dict) else part.pop(key)
    elif choice == 1 and isinstance(part, dict):
        # The name of a field that has an alias is an issue.
        part[rng.choice(names)] = rng.choice(ODD)
    elif choice == 2 and isinstance(part, list):
        part.append(part[int(key)])
        part += part[-1:] * 2
    else:
        part[key] = rng.choice(ODD)
    return data


class Compare:
    """Runs each call on both paths."""

    def __init__(self) -> None:
        self.direct = self.issues = 0

    def __call__(self, run: Callable[[], object], context: object, direct: bool | None = None) -> bool:
        """`direct`: whether the fast path must take a correct input."""
        hits, _ = fast(True)
        quick = result(run)
        taken = fast(False)[0] - hits
        try:
            full = result(run)
        finally:
            fast(True)
        assert quick == full, context
        is_correct = isinstance(full, str)
        self.direct += taken
        self.issues += not is_correct
        assert direct is None or taken == (direct and is_correct), (context, direct, full)
        return is_correct


@pytest.mark.parametrize("seed", range(12))
def test_random_schemas(generate: Generate, seed: int) -> None:
    rng = random.Random(seed)
    schema, types = random_schema(rng)
    module: ModuleType = generate(schema, rng.choice(["strict", "lax"]))
    compare = Compare()
    for made in types:
        kind = getattr(module, made.name)
        names = [entry.name for entry in made.entries]
        for _ in range(25):
            data, raw = made.value(rng, 0, False), json.dumps(made.value(rng, 0, True), ensure_ascii=False)
            compare(lambda: kind.parse_json(raw), (schema, made.name, raw), made.is_fast)
            if compare(lambda: kind.parse(data), (schema, made.name, data), made.is_fast):
                value = kind.parse(data)
                compare(value.dump, (schema, made.name, value), made.is_fast)
                compare(value.dump_json, (schema, made.name, value), made.is_fast)
                if names:
                    setattr(value, rng.choice(names), rng.choice(ODD))
                    compare(value.dump, (schema, made.name, value))
                    compare(value.dump_json, (schema, made.name, value))
            for _ in range(4):
                wrong = spoil(rng, data, [*names, "x"])
                compare(lambda: kind.parse(wrong), (schema, made.name, wrong))
                try:
                    text = json.dumps(wrong)
                except (TypeError, ValueError):
                    continue
                compare(lambda: kind.parse_json(text), (schema, made.name, text))
            for _ in range(2):
                at = rng.randrange(len(raw))
                cut = raw[:at] + rng.choice(['"', "{", "}", "[", ",", ":", "0", "-", "e1", " ", "\\", "\\u0061", "null", '"a":1,']) + raw[at + rng.randint(0, 2) :]
                compare(lambda: kind.parse_json(cut), (schema, made.name, cut))
    assert compare.direct > 100 and compare.issues > 500


@pytest.mark.parametrize("name", ["Grid", "Slugs", "Roles", "Slug", "Small", "Role", "Size", "Prices", "Moments"])
def test_types_with_no_object(generate: Generate, name: str) -> None:
    kind = getattr(generate(NAMED), f"{name}Type")
    values, is_fast = VALUES[name]
    compare = Compare()
    for value in values:
        compare(lambda: kind.parse(value), value, is_fast)
        compare(lambda: kind.parse_json(json.dumps(value)), value, is_fast)
        compare(lambda: kind.dump(kind.parse(value)), value)
        compare(lambda: kind.dump_json(kind.parse(value)), value)
    for value in ODD:
        compare(lambda: kind.parse(value), value)
        compare(lambda: kind.dump(value), value)
        compare(lambda: kind.dump_json(value), value)
