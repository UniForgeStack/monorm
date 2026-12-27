"""The fast path and the full check give the same result for the same input."""

from __future__ import annotations

import copy
import datetime as dt
import gc
import json
import math
import random
import signal
import struct
import sys
import sysconfig
import uuid
from collections.abc import Callable, Iterator
from decimal import Decimal
from functools import partial
from types import ModuleType
from typing import Any

import pytest
from conftest import Generate
from vali import ValidationError, _native
from vali._native import fast

SCHEMA = r"""
type Address {
  street String @length(1, 100)
  city String
  zip String @pattern("^[0-9]{5}$")
}

type User {
  id Int @range(min: 1)
  name String @length(1, 50)
  email String @pattern("^[^@]+@[^@]+$")
  score Float
  active Boolean
  note String?
  tags String[]
  address Address
}

type Page {
  users User[]
}

type Rules {
  part Float @range(min: -1.5, max: 2)
  list Int[] @range(max: 9) @length(1, 3)
  text String? @length(max: 2)
  open Address?
}

type Empty {}

type Outer {
  empty Empty
}

type Numbers {
  items Float[] @default([])
}

type Grid {
  rows Float[][]
}
"""


# The fast path is only for CPython with a GIL.
IS_ON = sys.implementation.name == "cpython" and not sysconfig.get_config_var("Py_GIL_DISABLED")
needs_fast = pytest.mark.skipif(not IS_ON, reason="this Python has no fast path")


@pytest.fixture(scope="module", params=["strict", "lax"])
def types(request: pytest.FixtureRequest, generate: Generate) -> ModuleType:
    return generate(SCHEMA, request.param)


@pytest.fixture(autouse=True)
def switch() -> Iterator[None]:
    yield
    fast(True)


def result(run: Callable[[], object]) -> object:
    """`repr` shows the difference of `1` and `1.0`, and of `0.0` and `-0.0`."""
    try:
        return repr(run())
    except ValidationError as error:
        return [repr(issue) for issue in error.issues]
    except Exception as error:  # noqa: BLE001
        return type(error), str(error)


def same(run: Callable[[], object], direct: bool | None = None) -> object:
    """The result of both paths. `direct`: the fast path must take the input, or must leave it."""
    hits, _ = fast(True)
    quick = result(run)
    taken = fast(False)[0] - hits
    full = result(run)
    fast(True)
    assert quick == full
    assert direct is None or taken == (direct and IS_ON), (direct, quick)
    return full


def text(rng: random.Random, low: int, high: int) -> str:
    letters = rng.choice(["abc XYZ/~\x7f", "é漢👍ß\u2028\ud7ff\uffff", 'a"\\\n\t\r\b\f\x00\x1f', 'aé"👍'])
    return "".join(rng.choice(letters) for _ in range(rng.choice([low, high, rng.randint(low, high)])))


def address(rng: random.Random) -> dict[str, Any]:
    return {"street": text(rng, 1, 100), "city": text(rng, 0, 20), "zip": f"{rng.randrange(10**5):05}"}


def user(rng: random.Random) -> dict[str, Any]:
    score = rng.choice([rng.uniform(-9, 9), rng.uniform(-1, 1) * 10.0 ** rng.randint(-320, 300), 0.0, -0.0, 1e16, 1e-5, 5e-324, 7, -(2**53) - 1])
    return {
        "id": rng.choice([1, 2**31 - 1, rng.randint(1, 10**6)]),
        "name": text(rng, 1, 50),
        "email": f"{rng.choice(['a', 'é', '漢 x'])}@{rng.choice(['b.c', '👍'])}",
        "score": score,
        "active": rng.random() < 0.5,
        "note": rng.choice([None, text(rng, 0, 9)]),
        "tags": [text(rng, 0, 12) for _ in range(rng.randint(0, 4))],
        "address": address(rng),
    }


def shuffled(rng: random.Random, value: Any) -> Any:
    if isinstance(value, dict):
        return {key: shuffled(rng, value[key]) for key in rng.sample(list(value), len(value))}
    return [shuffled(rng, item) for item in value] if isinstance(value, list) else value


class Text(str):
    pass


class Whole(int):
    pass


class Table(dict[str, Any]):
    pass


ODD: list[Any] = [
    *(None, True, False, 0, 1, -1, 2**31 - 1, 2**31, -(2**31), -(2**31) - 1, 2**53 + 1, 2**63, 10**400),
    *(1.0, -0.0, 1.5, 1e300, math.nan, math.inf, -math.inf),
    *("", "1", "true", "x@y", "12345", "123456", "12345\n", "é" * 50, "é" * 51, "a" * 101, "\ud800", b"x"),
    *([], ["a"], [None], [1], ("a",), {}, {"a": 1}, {1: 2}, Text("a@b"), Whole(3), Table(), object),
]


def spoiled(rng: random.Random, value: dict[str, Any]) -> dict[str, Any]:
    """A copy with one change at a random place."""
    out = copy.deepcopy(value)
    places: list[tuple[Any, Any]] = []

    def walk(part: Any) -> None:
        for key, item in list(part.items() if isinstance(part, dict) else enumerate(part)):
            places.append((part, key))
            if isinstance(item, dict | list):
                walk(item)

    walk(out)
    part, key = rng.choice(places)
    match rng.randrange(5):
        case 0:
            del part[key]
        case 1 if isinstance(part, dict):
            part["other"] = rng.choice(ODD)
        case 2 if isinstance(part, dict):
            part[f"{key}x"] = part.pop(key)
        case _:
            part[key] = rng.choice(ODD)
    return out


def test_correct_inputs_take_the_fast_path(types: ModuleType) -> None:
    rng = random.Random(1)
    for _ in range(150):
        data = shuffled(rng, {"users": [user(rng) for _ in range(rng.randint(0, 3))]})
        for ascii_only, indent in ((True, None), (False, 1)):
            raw = json.dumps(data, ensure_ascii=ascii_only, indent=indent)
            same(lambda: types.Page.parse_json(raw), direct=True)
            same(lambda: types.Page.parse_json(raw.encode()), direct=True)
        same(lambda: types.Page.parse(data), direct=True)
        value = types.Page.parse(data)
        same(value.dump, direct=True)
        same(value.dump_json, direct=True)
        assert types.Page.parse_json(value.dump_json()) == value == types.Page.parse(value.dump())


def test_changed_inputs(types: ModuleType) -> None:
    rng = random.Random(2)
    wrong = 0
    for _ in range(1500):
        data = spoiled(rng, {"users": [user(rng)]})
        wrong += isinstance(same(lambda: types.Page.parse(data)), list)
        try:
            raw = json.dumps(data)
        except (TypeError, ValueError):
            continue
        same(lambda: types.Page.parse_json(raw))
    assert 400 < wrong < 1500


def test_changed_text(types: ModuleType) -> None:
    rng = random.Random(3)
    marks = [b'"', b"\\", b"{", b"}", b"[", b"]", b",", b":", b"0", b"-", b".", b"e", b" ", b"\x00", b"\xff", b"\xc3", b"\\u", b"\\ud800", b"null", b"1.0"]
    for _ in range(2000):
        raw = json.dumps({"users": [user(rng)]}, ensure_ascii=rng.random() < 0.5).encode()
        at = rng.randrange(len(raw))
        raw = raw[:at] + rng.choice([b"", rng.choice(marks)]) + raw[at + rng.randint(0, 3) :] if rng.random() < 0.8 else raw[:at]
        same(lambda: types.Page.parse_json(raw))


def test_changed_instances(types: ModuleType) -> None:
    rng = random.Random(4)
    for _ in range(1200):
        value = types.Page.parse({"users": [user(rng)]})
        target = rng.choice([value, value.users[0], value.users[0].address])
        name = rng.choice(list(type(target).__fields__))
        if rng.random() < 0.2:
            delattr(target, name)
        else:
            other = types.User.parse(user(rng))
            setattr(target, name, rng.choice([*ODD, other, other.address, [other]]))
        same(value.dump)
        same(value.dump_json)


NUMBERS = "0 -0 1 01 1.0 1e2 1E+2 1e - +1 .5 1. 2147483647 2147483648 -2147483649 9007199254740993 1e400 -1e400 1e-400 0.1 123456789012345678901234567890 NaN Infinity"


@pytest.mark.parametrize("number", NUMBERS.split())
def test_numbers(types: ModuleType, number: str) -> None:
    raw = json.dumps(user(random.Random(5)) | {"id": 77777, "score": 88888})
    same(lambda: types.User.parse_json(raw.replace("77777", number)))
    same(lambda: types.User.parse_json(raw.replace("88888", number)))


@pytest.mark.parametrize("score", [2**53, 2**53 + 1, -(2**53) - 1, 2**63 - 1, 2**63, 10**308, 10**309])
def test_a_whole_number_for_a_float(types: ModuleType, score: int) -> None:
    same(lambda: types.User.parse(user(random.Random(5)) | {"score": score}))


KEYS = [
    '{"street":"a","city":"b","zip":"12345","zip":"54321"}',
    '{"street":"a","city":"b","city":"b"}',
    '{"street":"a","city":"b","zip":"12345","more":{"a":[1,2]}}',
    '{"stre\\u0065t":"a","city":"b","zip":"12345"}',
    '{"street":"\\ud83d\\udc4d","city":"\\u00e9\\/","zip":"12345"}',
    '{"street":"\\ud83d","city":"b","zip":"12345"}',
    '{"street":"\\ud83dx\\udc4d","city":"b","zip":"12345"}',
    '{"street":"\\x","city":"b","zip":"12345"}',
    '{"street":"a\nb","city":"b","zip":"12345"}',
    '{"street":"a","city":"b","zip":"12345"} x',
    '{"street":"a","city":"b","zip":"12345",}',
    '\t{ "street" :\r\n"a" ,"city":"b","zip":"12345" }\n',
    '\ufeff{"street":"a","city":"b","zip":"12345"}',
    *("{}", "[]", "null", "", " ", "[" * 200, '{"street":' * 200),
]


@pytest.mark.parametrize("raw", KEYS)
def test_keys_and_text(types: ModuleType, raw: str) -> None:
    same(lambda: types.Address.parse_json(raw))
    same(lambda: types.Address.parse_json(raw.encode()))


def test_other_input_types(types: ModuleType) -> None:
    raw = KEYS[4]
    inputs: list[Any] = [bytearray(raw.encode()), memoryview(raw.encode()), Text(raw), "\ud800", None, 1]
    for data in inputs:
        same(lambda: types.Address.parse_json(data))
    value = types.Address.parse_json(raw)
    inputs = [value, Table(value.dump()), [], None, types.Address]
    for data in inputs:
        same(lambda: types.Address.parse(data))


CHANGES: list[dict[str, Any]] = [
    *({}, {"part": 2}, {"part": 2.0000001}, {"part": -1.5}, {"part": -1.6}, {"open": None}, {"open": {}}),
    *({"list": []}, {"list": [9, 9, 9]}, {"list": [1, 10]}, {"list": [1, 1, 1, 1]}, {"text": "éé"}, {"text": "👍👍👍"}, {"text": None}),
]


@pytest.mark.parametrize("change", CHANGES)
def test_rules(types: ModuleType, change: dict[str, Any]) -> None:
    data = {"part": 0.5, "list": [1], "text": "a", "open": address(random.Random(6))} | change
    assert same(lambda: types.Rules.parse(data)) == same(lambda: types.Rules.parse_json(json.dumps(data)))


def test_a_subclass(types: ModuleType) -> None:
    class Plain(types.Address):  # type: ignore[misc, name-defined]
        pass

    class Own(types.Address):  # type: ignore[misc, name-defined]
        def __init__(self, **values: Any) -> None:
            super().__init__(**values)
            self.seen = True

    data = address(random.Random(7))
    raw = json.dumps(data)
    for kind, direct in ((Plain, True), (Own, False)):
        same(lambda: kind.parse(data), direct)
        same(lambda: kind.parse_json(raw), direct)
        assert type(kind.parse(data)) is kind
        assert kind.parse(data).dump() == data
    assert Own.parse(data).seen and Own.parse_json(raw).seen
    outer = types.User.parse(user(random.Random(8)))
    outer.address = Plain.parse(data)
    same(outer.dump, direct=True)
    same(outer.dump_json, direct=True)


@pytest.mark.parametrize("raw", ["}", "", "{", "{}", " { } ", "{}}", "{,}", "[]", '{"a":1}'])
def test_a_type_with_no_fields(types: ModuleType, raw: str) -> None:
    same(lambda: types.Empty.parse_json(raw), direct=raw.strip() in ("{}", "{ }", '{"a":1}'))
    same(lambda: types.Outer.parse_json('{"empty":' + raw + "}"), direct=raw.strip() in ("{}", "{ }", '{"a":1}'))


def test_the_class_check_runs_no_code_of_a_user(types: ModuleType) -> None:
    calls: list[object] = []

    class Loud:
        def __get__(self, instance: object, owner: object) -> object:
            calls.append(instance)
            return "Ada"

    class Named(types.Address):  # type: ignore[misc, name-defined]
        city = Loud()

    class Mixin:
        def __getattr__(self, name: str) -> object:
            raise AttributeError(name)

    class Mixed(types.Address, Mixin):  # type: ignore[misc, name-defined]
        pass

    data = address(random.Random(7))
    outer = types.User.parse(user(random.Random(8)))
    outer.address = object.__new__(Named)
    fast(False)
    result(outer.dump)
    count = len(calls)
    calls.clear()
    fast(True)
    result(outer.dump)
    assert len(calls) == count
    same(lambda: Mixed.parse(data), direct=False)


def test_a_finalizer_sees_no_half_made_instance(types: ModuleType) -> None:
    ends: list[object] = []

    class Closed(types.Address):  # type: ignore[misc, name-defined]
        def __del__(self) -> None:
            ends.append(self.zip)

    data = address(random.Random(7))
    same(lambda: Closed.parse(data), direct=False)
    ends.clear()
    for raw in (json.dumps(data | {"zip": "x"}), json.dumps(data)[:-1]):
        same(lambda: Closed.parse_json(raw))
    gc.collect()
    assert ends == []


def test_the_result_shares_no_list_with_the_input(types: ModuleType) -> None:
    data = user(random.Random(9)) | {"tags": ["a"]}
    value = types.User.parse(data)
    out = value.dump()
    assert value.tags == data["tags"] == out["tags"]
    assert value.tags is not data["tags"] and out["tags"] is not value.tags


def test_no_reference_is_lost(types: ModuleType) -> None:
    rng = random.Random(10)
    data = {"users": [user(rng) for _ in range(20)]}
    raw = json.dumps(data)
    bad = json.dumps({"users": [*data["users"], {}]})
    value = types.Page.parse(data)

    def turn() -> None:
        for _ in range(20):
            types.Page.parse(data).dump()
            types.Page.parse_json(raw).dump_json()
            result(lambda: types.Page.parse_json(bad))
            result(lambda: types.Page.parse({"users": [*data["users"], 1]}))
        gc.collect()

    turn()
    watched = [data["users"][0], data["users"][0]["name"], data["users"][0]["tags"], value.users[0], types.User, types.Page]
    before, blocks = [sys.getrefcount(item) for item in watched], sys.getallocatedblocks()
    turn()
    assert [sys.getrefcount(item) for item in watched] == before
    assert abs(sys.getallocatedblocks() - blocks) < 200


def forward_new(kind: type, **values: Any) -> object:
    return object.__new__(kind)


def own_init(self: object, **values: Any) -> None:
    for name, value in values.items():
        setattr(self, name, value)


class Meta(type):
    pass


class Loud:
    """A descriptor in the place of a field."""

    def __get__(self, instance: object, owner: object) -> object:
        return "Ada"

    def __set__(self, instance: object, value: object) -> None:
        pass


# Each of these can see or change how an instance is made or read.
OWN: dict[str, Callable[[], dict[str, Any]]] = {
    "__init__": lambda: {"__init__": own_init},
    "__new__": lambda: {"__new__": forward_new},
    "__setattr__": lambda: {"__setattr__": lambda self, name, value: object.__setattr__(self, name, value)},
    "__getattribute__": lambda: {"__getattribute__": lambda self, name: object.__getattribute__(self, name)},
    "__getattr__": lambda: {"__getattr__": lambda self, name: "Ada"},
    "__del__": lambda: {"__del__": lambda self: None},
    "city": lambda: {"city": Loud()},
}


@pytest.mark.parametrize("name", OWN)
@pytest.mark.parametrize("is_late", [False, True])
def test_a_subclass_with_own_code(types: ModuleType, name: str, is_late: bool) -> None:
    """Also when the class gets the code after the fast path has used it."""
    data = address(random.Random(7))
    raw = json.dumps(data)
    outer = types.User.parse(user(random.Random(8)))
    kind: Any = type("Own", (types.Address,), {} if is_late else OWN[name]())
    if is_late:
        same(lambda: kind.parse(data), direct=True)
        setattr(kind, name, OWN[name]()[name])
    same(lambda: kind.parse(data), direct=False)
    same(lambda: kind.parse_json(raw), direct=False)
    outer.address = kind.parse(data)
    same(outer.dump, direct=False)
    same(outer.dump_json, direct=False)
    if is_late:
        delattr(kind, name)
        # Python itself refuses the call of a class that has lost its `__new__`.
        same(lambda: kind.parse(data), direct=name != "__new__")


def test_a_subclass_with_a_metaclass(types: ModuleType) -> None:
    kind: Any = Meta("Own", (types.Address,), {})
    same(lambda: kind.parse(address(random.Random(7))), direct=False)


def test_a_changed_base(generate: Generate) -> None:
    types = generate(SCHEMA)
    data = address(random.Random(7))
    kind: Any = type("Plain", (types.Address,), {})
    same(lambda: kind.parse(data), direct=True)
    types.Address.__setattr__ = lambda self, name, value: object.__setattr__(self, name, value)
    same(lambda: kind.parse(data), direct=False)
    same(lambda: types.Address.parse(data), direct=False)
    del types.Address.__setattr__
    same(lambda: kind.parse(data), direct=True)


def test_the_text_of_a_float_is_that_of_python(types: ModuleType) -> None:
    rng = random.Random(11)
    floats = [struct.unpack("<d", rng.randbytes(8))[0] for _ in range(20_000)]
    floats += [sign * float(f"{rng.randint(1, 9999)}e{exponent}") for exponent in range(-30, 30) for sign in (1, -1)]
    value = types.Numbers.parse({"items": [n for n in floats if math.isfinite(n)] + [0.0, -0.0, 5e-324]})
    expected = ",".join(map(repr, value.items)).encode()
    for on in (True, False):
        fast(on)
        assert value.dump_json() == b'{"items":[' + expected + b"]}"


class Zone(dt.tzinfo):
    def utcoffset(self, at: dt.datetime | None) -> dt.timedelta:
        raise RuntimeError("own code")

    dst = utcoffset

    def tzname(self, at: dt.datetime | None) -> str:
        return "own"


UTC = dt.timezone.utc
FOREIGN: list[object] = [
    dt.datetime(2026, 1, 2),
    dt.datetime(2026, 1, 2, tzinfo=UTC),
    dt.datetime(1, 1, 1, tzinfo=dt.timezone(dt.timedelta(hours=5))),
    dt.date(2026, 1, 2),
    dt.time(1, 2),
    dt.time(1, 2, tzinfo=Zone()),
    dt.timedelta.max,
    b"\xff",
    uuid.UUID(int=1),
    Decimal("NaN"),
    Decimal("1.5"),
    10**30,
    10**5000,
    math.nan,
    math.inf,
    "\ud800",
    {1, 2},
    (1, (dt.date(2026, 1, 2),)),
    [b"a", {"a": ()}],
]


@pytest.mark.parametrize("more", FOREIGN, ids=lambda more: type(more).__name__)
def test_a_value_that_is_skipped(types: ModuleType, more: object) -> None:
    same(lambda: types.Address.parse(address(random.Random(7)) | {"more": more}), direct=True)


@pytest.mark.parametrize("more", [dt.datetime(2026, 1, 2, tzinfo=Zone()), {1: 2}, object(), type("Text", (str,), {})("a")], ids=lambda more: type(more).__name__)
def test_a_skipped_value_for_the_full_check(types: ModuleType, more: object) -> None:
    same(lambda: types.Address.parse(address(random.Random(7)) | {"more": more}), direct=False)


class Number:
    def __index__(self) -> int:
        raise RuntimeError("own code")


@pytest.mark.parametrize("number", [None, "a", Number(), True])
def test_a_broken_uuid_that_is_skipped(types: ModuleType, number: object) -> None:
    more = object.__new__(uuid.UUID)
    if number is not None:
        object.__setattr__(more, "int", number)
    same(lambda: types.Address.parse(address(random.Random(7)) | {"more": more}), direct=False)


@pytest.mark.parametrize("count", [31, 32, 33, 34, 200])
def test_many_unknown_keys(types: ModuleType, count: int) -> None:
    more = {f"key {i}": i for i in range(count)}
    data = more | address(random.Random(7))
    raw = json.dumps(data)
    same(lambda: types.Address.parse(data), direct=True)
    same(lambda: types.Address.parse_json(raw), direct=True)
    for again in (0, count - 1):
        twice = f'{raw[:-1]},"key {again}":1}}'
        same(partial(types.Address.parse_json, twice), direct=False)


def test_a_key_with_an_escape(types: ModuleType) -> None:
    raw = json.dumps(address(random.Random(7)))
    same(lambda: types.Address.parse_json(raw.replace('"city"', '"\\u0063ity"')), direct=True)
    same(lambda: types.Address.parse_json(raw[:-1] + ',"\\u00e9":1}'), direct=True)
    same(lambda: types.Address.parse_json(raw[:-1] + ',"\\u00e9":1,"é":1}'), direct=False)
    same(lambda: types.Address.parse_json(raw[:-1] + ',"\\u0063ity":""}'), direct=False)
    same(lambda: types.Address.parse_json(raw[:-1] + ',"\\ud800":1}'), direct=False)


def test_a_tuple_for_a_list(types: ModuleType) -> None:
    page = {"users": tuple(user(random.Random(i)) for i in range(3))}
    same(lambda: types.Page.parse(page), direct=True)
    for items in ((), (1,), (1, 2, 3), (1, 2, 3, 4), (10,), ("a",)):
        same(partial(types.Rules.parse, {"part": 1.0, "list": items}))
    value = types.Page.parse(page)
    value.users = tuple(value.users)
    same(value.dump, direct=True)
    same(value.dump_json, direct=True)


@pytest.mark.parametrize("levels", range(125, 131))
def test_the_depth_of_a_value_that_is_skipped(types: ModuleType, levels: int) -> None:
    data = address(random.Random(7))
    more: Any = 1
    for _ in range(levels):
        more = [more]
    same(lambda: types.Address.parse(data | {"more": more}))
    same(lambda: types.Address.parse(data | {"more": tuple(more)}))
    same(lambda: types.Address.parse_json(json.dumps(data | {"more": more})))


@pytest.mark.parametrize("more", ['{"a":1,"a":2}', '[{"a":{"b":1,"b":1}}]', '"\\ud800"', '"\\x"', "01", "1e999", "nul", "[1,]", '"a\nb"'])
def test_the_text_of_a_value_that_is_skipped(types: ModuleType, more: str) -> None:
    raw = json.dumps(address(random.Random(7)))[:-1]
    same(lambda: types.Address.parse_json(f'{raw},"more":{more}}}'))
    same(lambda: types.Address.parse_json(f'{raw},"more":1,"more":{more}}}'))


def test_each_instance_has_its_own_default_list(types: ModuleType) -> None:
    for one, two in ((types.Numbers.parse({}), types.Numbers.parse({})), (types.Numbers.parse_json("{}"), types.Numbers.parse_json("{}"))):
        one.items.append(1.0)
        assert two.items == []


@pytest.mark.parametrize("name", ["parse", "dump"])
def test_a_budget_of_values(types: ModuleType, name: str) -> None:
    """Many references to one list are many values."""
    row = [0.0] * 1000
    value = types.Grid(rows=[row] * 1001)
    same(value.dump if name == "dump" else lambda: types.Grid.parse({"rows": [row] * 1001}))


EVENT = """
type Event {
  id Uuid?
  at DateTime?
  day Date?
  price Decimal?
}
"""
ID = "0198f1f0-0000-7abc-8def-0123456789ab"
MOMENTS: list[tuple[str, Any, bool]] = [
    ("id", ID, True),
    ("id", ID.upper(), True),
    ("id", "0" * 8 + "-0000-0000-0000-" + "0" * 12, True),
    ("id", "f" * 8 + "-ffff-ffff-ffff-" + "f" * 12, True),
    ("id", ID.replace("-", ""), False),
    ("id", ID[:-1] + "g", False),
    ("id", uuid.UUID(ID), True),
    ("id", uuid.UUID(ID, is_safe=uuid.SafeUUID.safe), True),
    ("id", type("OwnId", (uuid.UUID,), {})(ID), False),
    ("at", dt.datetime(1, 1, 1, tzinfo=dt.timezone.utc), True),
    ("at", dt.datetime(9999, 12, 31, 23, 59, 59, 999_999, tzinfo=dt.timezone.utc, fold=1), True),
    ("at", dt.datetime(2026, 1, 2, 3, 4, 5, 6, tzinfo=dt.timezone(dt.timedelta(hours=2))), True),
    ("at", dt.datetime(1, 1, 1, tzinfo=dt.timezone(dt.timedelta(hours=2))), False),
    ("at", dt.datetime(2026, 1, 2), False),
    ("at", dt.date(2026, 1, 2), False),
    ("day", dt.date(1, 1, 1), True),
    ("day", dt.date(9999, 12, 31), True),
    ("day", dt.datetime(2026, 1, 2), False),
    *(("price", Decimal(text), True) for text in ("0", "0.00", "-0", "-0.00", "1.50", "-1.50", "1E+3", "1E-9", "9" * 1000)),
    *(("price", Decimal(text), False) for text in ("NaN", "sNaN", "Infinity", "-Infinity", "9" * 1001, "1E+1000000")),
    *(("price", text, True) for text in ("0", "-0", "-0.00", "1.50", "-1.50")),
    *(("price", text, False) for text in ("1e3", "NaN", ".5", "1.", " 1", "\u0661", "9" * 1001)),
]


@pytest.fixture(scope="module", params=["strict", "lax"])
def events(request: pytest.FixtureRequest, generate: Generate) -> ModuleType:
    return generate(EVENT, request.param)


@pytest.mark.parametrize(("name", "value", "direct"), MOMENTS)
def test_scalars_with_a_class_of_python(events: ModuleType, name: str, value: Any, direct: bool) -> None:
    kind = events.Event
    data = {"id": None, "at": None, "day": None, "price": None, name: value}
    same(lambda: kind.parse(data), direct)
    event = kind(**data)
    if isinstance(value, str):
        same(lambda: kind.parse_json(json.dumps(data)), direct)
        same(event.dump)
        same(event.dump_json)
    else:
        same(event.dump, direct)
        same(event.dump_json, direct)
    if direct:
        for copied in (getattr(kind.parse(data), name), event.dump()[name]):
            if name == "id":
                assert (copied, hash(copied)) == (uuid.UUID(str(value)), hash(uuid.UUID(str(value))))
                assert copied.is_safe is uuid.SafeUUID.unknown
                with pytest.raises(TypeError):
                    copied.int = 1


SCALARS = """
type Scalars {
  id Uuid? @optional
  at DateTime? @optional
  day Date? @optional
  clock Time? @optional
  length Duration? @optional
  raw Bytes? @optional
  price Decimal? @optional
}

type Ruled {
  price Decimal? @range(min: -5) @optional
  raw Bytes? @length(max: 9) @optional
}

type Moment = DateTime

type Nested {
  list Decimal[]
  rows Date[][]
  map Map<DateTime>
  named Moment
  renamed Uuid @alias("other_name")
  inner Ruled
}
"""
UTC = dt.timezone.utc


class OwnDecimal(Decimal):
    pass


class OwnDate(dt.date):
    pass


# The last item tells if the result has the same object.
OBJECTS: list[tuple[str, Any, bool]] = [
    ("id", uuid.UUID(ID), True),
    ("id", uuid.UUID(ID, is_safe=uuid.SafeUUID.safe), False),
    ("at", dt.datetime(2026, 1, 2, 3, 4, 5, 6, tzinfo=UTC), True),
    ("at", dt.datetime(2026, 1, 2, tzinfo=UTC, fold=1), False),
    ("at", dt.datetime(2026, 1, 2, tzinfo=dt.timezone(dt.timedelta(hours=2))), False),
    ("at", dt.datetime(2026, 1, 2, tzinfo=dt.timezone(dt.timedelta(0), "Z")), False),
    ("day", dt.date(2026, 1, 2), True),
    ("day", OwnDate(2026, 1, 2), False),
    ("clock", dt.time(3, 4, 5, 6), True),
    ("clock", dt.time(3, 4, fold=1), False),
    ("length", dt.timedelta(days=-1, microseconds=7), True),
    ("raw", b"a text", True),
    ("raw", type("OwnBytes", (bytes,), {})(b"a text"), False),
    *(("price", Decimal(text), True) for text in ("1000.50", "-1.50", "0.00")),
    *(("price", Decimal(text), False) for text in ("-0", "1E+3")),
    ("price", OwnDecimal("1.5"), False),
]


@pytest.fixture(scope="module", params=["strict", "lax"])
def scalars(request: pytest.FixtureRequest, generate: Generate) -> ModuleType:
    return generate(SCALARS, request.param)


@pytest.mark.parametrize("on", [True, False])
@pytest.mark.parametrize(("name", "value", "is_same"), OBJECTS)
def test_the_object_of_a_scalar_that_cannot_change(scalars: ModuleType, name: str, value: Any, is_same: bool, on: bool) -> None:
    fast(on)
    for kind in (scalars.Scalars, scalars.Ruled):
        if name not in kind.__annotations__:
            continue
        for found in (getattr(kind.parse({name: value}), name), getattr(kind.parse(kind(**{name: value})), name), kind(**{name: value}).dump()[name]):
            assert (found is value) == is_same
            assert found == value
            if not is_same:
                assert type(found) in (uuid.UUID, dt.datetime, dt.date, dt.time, bytes, Decimal)
                assert getattr(found, "fold", 0) == 0
                assert getattr(found, "tzinfo", None) in (None, UTC)


@pytest.mark.parametrize("on", [True, False])
def test_each_place_has_its_own_object(scalars: ModuleType, on: bool) -> None:
    """Equal objects do not take the place of each other."""
    fast(on)
    one, two = Decimal("1000.5"), Decimal("1000.5")
    day, at, key = dt.date(2026, 1, 2), dt.datetime(2026, 1, 2, tzinfo=UTC), uuid.UUID(ID)
    data = {"list": [one, Decimal("1E+3"), two], "rows": [[], [day]], "map": {"b": at}, "named": at, "other_name": key, "inner": {"price": two}}
    value = scalars.Nested.parse(data)
    assert value.list[0] is one
    assert value.list[2] is two
    assert value.rows[1][0] is day
    assert value.map["b"] is at
    assert value.named is at
    assert value.renamed is key
    assert value.inner.price is two
    out = value.dump()
    assert out == data | {"inner": out["inner"]}
    assert out["list"] is not value.list
    assert out["list"][0] is one
    assert out["list"][2] is two
    assert out["rows"][1][0] is day
    assert out["map"]["b"] is at
    assert out["named"] is at
    assert out["other_name"] is key
    assert out["inner"]["price"] is two


INTERRUPTED = """
type Prices {
  items Decimal[]
}

type Ruled {
  items Decimal[] @range(min: 0)
}
"""


needs_timer = pytest.mark.skipif(not hasattr(signal, "setitimer"), reason="this system has no timer signal")


def interrupts(call: Callable[[int], object], count: int = 50_000) -> None:
    """The exception of a signal handler that runs in `call` comes out of it; `call` gets the count of its items."""
    is_inside = was_inside = False
    seen = 0

    def stop(*_: object) -> None:
        nonlocal was_inside
        was_inside = is_inside
        # An ordinary class, because a timeout is often one.
        raise ValueError("stop")

    before = signal.signal(signal.SIGALRM, stop)
    try:
        # The signal can also come in a part that keeps each error, so one time is not a proof.
        while seen < 8:
            assert count < 10**7, "the handler did not run in the call"
            was_inside = False
            made = call(count)
            assert callable(made)
            try:
                signal.setitimer(signal.ITIMER_REAL, 0.001 + 0.0005 * seen)
                is_inside = True
                made()
                is_inside = False
                signal.setitimer(signal.ITIMER_REAL, 0)
            except ValueError as error:
                is_inside = False
                assert error.args == ("stop",)
                seen += was_inside
            else:
                assert not was_inside, "the exception is lost"
                count *= 2
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, before)


@needs_timer
@pytest.mark.parametrize("on", [True, False])
@pytest.mark.parametrize("name", ["parse", "parse with a rule", "dump", "dump_json"])
def test_the_exception_of_a_signal_handler(generate: Generate, name: str, on: bool) -> None:
    kind = getattr(generate(INTERRUPTED), "Ruled" if name == "parse with a rule" else "Prices")

    def call(count: int) -> object:
        value = kind(items=[Decimal("1.5")] * count)
        return partial(kind.parse, {"items": value.items}) if name.startswith("parse") else getattr(value, name)

    fast(on)
    interrupts(call)


@needs_timer
@pytest.mark.parametrize("on", [True, False])
@pytest.mark.parametrize("name", ["parse", "dump", "parse_json", "dump_json"])
def test_the_exception_of_a_signal_handler_in_a_long_number(generate: Generate, name: str, on: bool) -> None:
    kind = generate("type Numbers {\n  items Json\n}\n").Numbers
    number = 10**4000

    def call(count: int) -> object:
        items = [number] * count
        if name == "parse_json":
            return partial(kind.parse_json, '{"items":[' + ",".join([str(number)] * count) + "]}")
        return partial(kind.parse, {"items": items}) if name == "parse" else getattr(kind(items=items), name)

    fast(on)
    interrupts(call, 50)


@needs_fast
@needs_timer
def test_the_exception_of_a_signal_handler_at_the_load(generate: Generate, monkeypatch: pytest.MonkeyPatch) -> None:
    kinds = "".join(f"  value{i}\n" for i in range(1000))
    made: list[tuple[Any, ...]] = []

    class Schema:
        def __new__(cls, *arguments: Any) -> Any:
            made.append(arguments)
            return native(*arguments)

    native = _native.Schema
    monkeypatch.setattr(_native, "Schema", Schema)
    generate(f"enum Kind {{\n{kinds}}}\n\n" + "".join(f"type T{i} {{\n  kind Kind\n}}\n\n" for i in range(60)))
    interrupts(lambda _: partial(native, *made[0]), 1)
