"""The fast path and the full check give the same result for random schemas and random inputs."""

from __future__ import annotations

import copy
import datetime as dt
import json
import random
import re
import sys
import uuid
import zlib
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from decimal import Decimal
from types import ModuleType
from typing import Any

import pytest
from conftest import Generate
from test_fast import Text, Whole, needs_fast, result
from vali import UNSET, Issue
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
    "DateTime": (["2026-01-02T03:04:05.678Z", "2026-01-01T01:00:00+02:00"], [dt.datetime(2026, 1, 2, 3, 4, 5, 678901, UTC), dt.datetime(2026, 1, 2, tzinfo=dt.timezone(dt.timedelta(hours=2)))], [], ['"2026-01-02T00:00:00Z"', "now()", "now()"]),
    "Date": (["2026-01-02", "0001-01-01"], [dt.date(2026, 1, 2)], [], ['"2026-01-02"', "now()", "now()"]),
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
# Some correct values of the types of `NAMED`.
VALUES: dict[str, list[Any]] = {
    "Role": ["admin", "guest"],
    "Size": ["small", "large"],
    "Slug": ["a", " ab ", "abc"],
    "Short": ["a", " ab "],
    "Small": [1, 5, -3],
    "Grid": [[], [[]], [[1, None], [2]]],
    "Slugs": [[], ["a"], [" b ", "c"]],
    "Roles": [[], ["admin", "guest"]],
    "Prices": [{}, {"a": 1}, {"": 1, "é": 2, 'q"\n': 3}],
    "Moments": [[], [{"a": "2026-01-02"}, {}]],
}
KEYS = ["a", "b", "", "é", 'q"\n', "f0", "unknown", "👍"]
# The checks of a field of each type.
CHECKS: dict[str, list[str]] = {
    "Int": ["{0} > 0", "{0} != 3", "abs({0}) < 2000", "10 / {0} > 1", "{0} + 1 > 0", "{0}.in_([0, 1, 9])"],
    "BigInt": ["{0} + 1 > 0", "{0} != 7"],
    "Small": ["{0} > 0"],
    "Float": ["{0} < 5", "{0} != 0"],
    "Decimal": ["{0} > 1", "{0} == 1.5"],
    "Boolean": ["{0} == true", "~({0} == true)"],
    "String": ["char_length({0}) < 3", "lower({0}) == {0}", '{0} != "a"'],
    "Slug": ["char_length({0}) < 3"],
    "Role": ["{0} == admin"],
    "Size": ['{0} == "small"'],
    "DateTime": ["{0} < now()", '{0} > "2026-01-02T00:00:00Z"'],
    "Date": ['{0} > "2026-01-01"'],
    "Time": ['{0} > "01:00:00"'],
    "Duration": ['{0} > "PT1M"'],
    "Uuid": [f'{{0}} != "{ID}"'],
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
    # The type of a field that is not a list or a map.
    one: str | None = None


@dataclass
class Made:
    name: str
    entries: list[Entry] = field(default_factory=list)
    # The types of a union.
    members: list[Made] = field(default_factory=list)

    def value(self, rng: random.Random, depth: int, is_json: bool) -> dict[str, Any]:
        if self.members:
            return rng.choice(self.members).value(rng, depth, is_json)
        out = {entry.key: entry.value(rng, depth, is_json) for entry in self.entries if not entry.can_be_absent or rng.random() < 0.7}
        if rng.random() < 0.2:
            foreign = [] if is_json else [(1, (b"a",)), dt.datetime(2026, 1, 2, tzinfo=UTC), dt.time(1), uuid.UUID(ID), Decimal("NaN"), 10**30, {1}]
            out["unknown"] = rng.choice([None, 1, -1.5, "é", [], [[1], {"a": "b"}], {"a": {"b": [True]}}, *foreign])
        return {key: out[key] for key in rng.sample(list(out), len(out))} if rng.random() < 0.3 else out


def random_schema(rng: random.Random) -> tuple[str, list[Made]]:
    parts = [NAMED]
    types: list[Made] = []
    tagged: list[Made] = []
    tag = rng.choice(["kind", "the kind"])
    for number in range(18):
        made = Made(f"T{number}")
        types.append(made)
        if len(tagged) > 1 and rng.random() < 0.25:
            made.members = rng.sample(tagged, rng.randint(2, min(3, len(tagged))))
            parts.append(f"type {made.name} = {' | '.join(member.name for member in made.members)}\n")
            continue
        lines = []
        for index in range(rng.randint(0, 7)):
            line, entry = random_field(rng, made, types[:-1], index)
            lines.append(line)
            made.entries.append(entry)
        if rng.random() < 0.4:
            tagged.append(made)
            at = rng.randint(0, len(lines))
            lines.insert(at, f'  kind "{made.name}"' + (f' @alias("{tag}")' if tag != "kind" else ""))
            made.entries.insert(at, Entry("kind", tag, False, lambda rng, depth, is_json, name=made.name: name))  # type: ignore[misc]
        extra = rng.choice(["", "", "", "forbid", "allow", "allow"])
        if extra:
            lines.append(f"  @@extra({extra})")
        for _ in range(rng.choice([0, 0, 0, 1, 2])):
            if expression := random_check(rng, made.entries):
                lines.append(f"  @@check({expression})")
        lines += [f'  @@hook("{rng.choice(HOOKS)}")' for _ in range(rng.choice([0, 0, 0, 0, 1, 2]))]
        parts.append(f"type {made.name} {{\n" + "\n".join(lines) + "\n}\n")
    return "\n".join(parts), types


def random_check(rng: random.Random, entries: list[Entry]) -> str:
    entries = [entry for entry in entries if entry.name != "kind"]
    if not entries:
        return ""
    known = [rng.choice(CHECKS[entry.one]).format(entry.name) for entry in entries if entry.one in CHECKS]
    numbers = [entry.name for entry in entries if entry.one in ("Int", "BigInt", "Small", "Float", "Decimal")]
    if len(numbers) > 1:
        known.append("{} != {}".format(*rng.sample(numbers, 2)))
    known.append(f"{rng.choice(entries).name} != null")
    return " | ".join(rng.sample(known, min(len(known), rng.choice([1, 1, 2]))))


def random_field(rng: random.Random, owner: Made, types: list[Made], index: int) -> tuple[str, Entry]:
    rules, defaults = [], []
    kind = rng.choice(["scalar"] * 5 + ["named"] * 3 + ["type"] * 3 + ["self"])
    if kind == "type" and types:
        target = rng.choice(types[-4:])
        ty = target.name
        one: Callable[[random.Random, int, bool], Any] = target.value
    elif kind == "self":
        ty, one = owner.name, owner.value
    elif kind == "named":
        ty = rng.choice(list(VALUES))
        values = VALUES[ty]
        one = lambda rng, depth, is_json: rng.choice(values)  # noqa: E731
        defaults = ["admin"] if ty == "Role" else ['"small"'] if ty == "Size" else []
    else:
        ty = rng.choice(list(SCALARS))
        texts, objects, all_rules, defaults = SCALARS[ty]
        rules = [rng.choice(all_rules)] if all_rules and rng.random() < 0.5 else []
        one = lambda rng, depth, is_json: rng.choice(texts if is_json else texts + objects)  # noqa: E731
    many = rng.choice(["{}[]", "Map<{}>"]) if ty == owner.name else rng.choice(["{}"] * 7 + ["{}[]"] * 2 + ["Map<{}>", "Map<{}[]>", "Map<{}>[]"])
    is_list = many != "{}"
    # `null` is already a value of `Json`.
    item_null, null = ty != "Json" and is_list and rng.random() < 0.3, ty != "Json" and rng.random() < 0.3

    def value(rng: random.Random, depth: int, is_json: bool) -> Any:
        if null and rng.random() < 0.3:
            return None
        if not is_list:
            return one(rng, depth, is_json)
        return several(rng, depth, many, lambda depth: None if item_null and rng.random() < 0.3 else one(rng, depth, is_json))

    name, key = f"f{index}", f"f{index}"
    marks = [*rules]
    if is_list and not rules and many.endswith("[]") and rng.random() < 0.3:
        marks.append("@length(max: 2)")
    if rng.random() < 0.2:
        key = rng.choice([f"Key{index}", f"é-{index}", f'a "{index}"', f"f{index}x"])
        marks.append(f"@alias({json.dumps(key, ensure_ascii=False)})")
    absent = rng.random()
    if absent < 0.2:
        marks.append("@optional")
    elif absent < 0.6 and is_list and ty != "Json" and "@length(1, 3)" not in rules:
        marks.append("@default([])" if many.endswith("[]") else "@default({})")
    elif absent < 0.6 and defaults and not rules and not is_list:
        marks.append(f"@default({rng.choice(defaults)})")
    elif not is_list and ty in CHECKS and rng.random() < 0.2:
        marks.append(f"@check({rng.choice(CHECKS[ty]).format(name)})")
    if rng.random() < 0.15:
        marks.append(f'@hook("{rng.choice(HOOKS)}")')
    shown = many.format(f"{ty}?" if item_null else ty)
    can_be_absent = any(mark.startswith(("@optional", "@default")) for mark in marks)
    return f"  {name} {shown}{'?' if null else ''} {' '.join(marks)}", Entry(name, key, can_be_absent, value, None if is_list else ty)


def several(rng: random.Random, depth: int, many: str, one: Callable[[int], Any]) -> Any:
    """A list or a map, as `many` says."""
    if many == "{}":
        return one(depth)
    is_list = many.endswith("[]")
    inner = many[:-2] if is_list else many[4:-1]
    count = rng.choice([0, 1, 2, 3]) if depth < 4 else 0
    items = [several(rng, depth + 1, inner, one) for _ in range(count)]
    return items if is_list else dict(zip(rng.sample(KEYS, count), items, strict=True))


def places(part: Any) -> list[tuple[Any, Any]]:
    out = []
    for key, item in list(part.items()) if isinstance(part, dict) else enumerate(part):
        out.append((part, key))
        if type(item) in (dict, list):
            out += places(item)
    return out


def spoil(rng: random.Random, data: dict[str, Any], names: list[str], made: list[Any]) -> dict[str, Any]:
    data = copy.deepcopy(data)
    found = places(data)
    part, key = rng.choice(found) if found else (data, "none")
    choice = rng.randrange(7)
    if choice == 0:
        part.pop(key, None) if isinstance(part, dict) else part.pop(key)
    elif choice == 1 and isinstance(part, dict):
        # The name of a field that has an alias is an issue.
        part[rng.choice(names)] = rng.choice(ODD)
    elif choice == 2 and isinstance(part, list):
        part.append(part[int(key)])
        part += part[-1:] * 2
    elif choice == 3 and made:
        part[key] = rng.choice(made)
    else:
        part[key] = rng.choice(ODD)
    return data


HOOKS = ["one", "two"]
NOW = re.compile(r"datetime\.(?:datetime|date)\((\d+(?:, \d+)*)(?:, tzinfo=datetime\.timezone\.utc)?\)")


def with_no_now(value: object) -> str:
    """The text of a value, with the same text for each time near now."""

    def text(found: re.Match[str]) -> str:
        parts = [int(part) for part in found[1].split(", ")]
        year, month, day, hour, minute, second, micro = [*parts, 0, 0, 0, 0, 0][:7]
        at = dt.datetime(year, month, day, hour, minute, second, micro, UTC)
        ago = dt.datetime.now(UTC) - at
        return "NOW" if dt.timedelta(0) <= ago < dt.timedelta(minutes=5) or len(parts) == 3 and ago < dt.timedelta(days=1, minutes=5) and ago > dt.timedelta(0) else found[0]

    return NOW.sub(text, value if isinstance(value, str) else repr(value))


def inside(value: Any) -> list[tuple[str | int, Any]]:
    """The names and the values of the parts of a value."""
    if isinstance(value, dict):
        return list(value.items())
    if isinstance(value, list):
        return list(enumerate(value))
    if not hasattr(value, "dump"):
        return []
    return [(name, getattr(value, name)) for name in value.__slots__ if name != "__weakref__"]


def damage(value: Any) -> None:
    for name, part in inside(value):
        damage(part)
        if not isinstance(value, (dict, list)):
            setattr(value, str(name), None)
    if isinstance(value, (dict, list)):
        value.clear()


class Hooks:
    """The hooks of the random types: they keep the text of their arguments and damage them, and the value decides whether they pass."""

    def __init__(self) -> None:
        self.calls: list[tuple[str, str, object]] = []
        self.is_wrong = False

    def __getattr__(self, name: str) -> Callable[[object, object], list[Issue] | None]:
        if name not in HOOKS:
            raise AttributeError(name)

        def run(value: object, context: object) -> list[Issue] | None:
            text = with_no_now(value)
            self.calls.append((name, text, context))
            number = zlib.crc32(text.encode("utf-8", "surrogatepass"))
            choice, part = number % 16, value
            path: list[str | int] = []
            while (parts := inside(part)) and len(path) < 4:
                key, part = parts[number // 16 % len(parts)]
                path.append(key)
            damage(value)
            self.is_wrong |= choice < 2
            if choice == 0:
                raise KeyError(text)
            return [Issue((*path, "in", 0), name, {}, "no")] if choice == 1 else None

        return run


@pytest.fixture
def hooks(monkeypatch: pytest.MonkeyPatch) -> Iterator[Hooks]:
    made = Hooks()
    monkeypatch.setitem(sys.modules, "random_hooks", made)
    yield made


class Compare:
    """Runs each call on both paths."""

    def __init__(self, hooks: Hooks) -> None:
        self.hooks = hooks
        self.direct = self.issues = self.called = 0

    def one(self, run: Callable[[], object]) -> tuple[object, object]:
        self.hooks.calls, self.hooks.is_wrong = [], False
        found = result(run)
        return with_no_now(found) if isinstance(found, str) else found, self.hooks.calls

    def __call__(self, run: Callable[[], object], context: object, direct: bool | None = None) -> bool:
        """`direct`: whether the fast path must take a correct input."""
        hits, _ = fast(True)
        quick = self.one(run)
        taken = fast(False)[0] - hits
        try:
            full = self.one(run)
        finally:
            fast(True)
        assert quick == full, context
        self.called += len(self.hooks.calls)
        is_correct = isinstance(full[0], str)
        if self.hooks.is_wrong:
            # The input is correct, and the hook did not pass it.
            return is_correct
        self.direct += taken
        self.issues += not is_correct
        assert direct is None or taken == (direct and is_correct), (context, direct, full)
        return is_correct


@pytest.mark.parametrize("seed", range(12))
def test_random_schemas(generate: Generate, hooks: Hooks, seed: int) -> None:
    rng = random.Random(seed)
    schema, types = random_schema(rng)
    module: ModuleType = generate(schema, rng.choice(["strict", "lax"]), hooks="random_hooks")
    compare = Compare(hooks)
    # The instances of all types so far.
    made_values: list[Any] = []
    for made in types:
        kind = getattr(module, f"{made.name}Type" if made.members else made.name)
        names = [entry.name for entry in made.entries]
        for _ in range(25):
            data, raw = made.value(rng, 0, False), json.dumps(made.value(rng, 0, True), ensure_ascii=False)
            # A few very large inputs take most of the time and have no other forms.
            if len(raw) > 20_000 or len(repr(data)) > 20_000:
                continue
            where = (schema, made.name, raw, data)
            compare(lambda: kind.parse_json(raw), where, True)
            if compare(lambda: kind.parse(data), where, True):
                value = kind.parse(data)
                dump, dump_json = (lambda: kind.dump(value), lambda: kind.dump_json(value)) if made.members else (value.dump, value.dump_json)
                compare(dump, where, True)
                compare(dump_json, where, True)
                compare(lambda: kind.parse(value), where)
                made_values.append(value)
                if fields := [name for name in value.__slots__ if name != "__weakref__"]:
                    value = copy.deepcopy(value)
                    dump, dump_json = (lambda: kind.dump(value), lambda: kind.dump_json(value)) if made.members else (value.dump, value.dump_json)
                    for _ in range(3):
                        setattr(value, rng.choice(fields), rng.choice([rng.choice(ODD), rng.choice(made_values)]))
                        changed = (schema, made.name, repr(value))
                        compare(dump, changed)
                        compare(dump_json, changed)
                        compare(lambda: kind.parse(value), changed)
            for _ in range(4):
                wrong = spoil(rng, data, [*names, "x"], made_values)
                spoiled = (schema, made.name, wrong)
                compare(lambda: kind.parse(wrong), spoiled)
                try:
                    text = json.dumps(wrong)
                except (TypeError, ValueError):
                    continue
                compare(lambda: kind.parse_json(text), spoiled)
            for _ in range(2):
                at = rng.randrange(len(raw))
                cut = raw[:at] + rng.choice(['"', "{", "}", "[", ",", ":", "0", "-", "e1", " ", "\\", "\\u0061", "null", '"a":1,']) + raw[at + rng.randint(0, 2) :]
                compare(lambda: kind.parse_json(cut), (schema, made.name, cut))
    assert compare.direct > 100 and compare.issues > 500 and compare.called > 100


@pytest.mark.parametrize("name", list(VALUES))
def test_types_with_no_object(generate: Generate, hooks: Hooks, name: str) -> None:
    kind = getattr(generate(NAMED), f"{name}Type")
    compare = Compare(hooks)
    for value in VALUES[name]:
        compare(lambda: kind.parse(value), value, True)
        compare(lambda: kind.parse_json(json.dumps(value)), value, True)
        compare(lambda: kind.dump(kind.parse(value)), value)
        compare(lambda: kind.dump_json(kind.parse(value)), value)
    for value in ODD:
        compare(lambda: kind.parse(value), value)
        compare(lambda: kind.dump(value), value)
        compare(lambda: kind.dump_json(value), value)
