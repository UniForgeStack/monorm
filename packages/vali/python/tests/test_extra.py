from __future__ import annotations

import copy
import json
import pickle
from datetime import date, datetime, timedelta, timezone
from decimal import Decimal
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest
from conftest import Generate
from test_objects import issues

SCHEMA = (Path(__file__).parents[2] / "js/test/schemas/extra.vali.prisma").read_text()
KEYS = ["__proto__", "constructor", "", "10", "2"]


@pytest.fixture(scope="module")
def m(generate: Generate) -> ModuleType:
    return generate(SCHEMA)


def test_the_extra_keys_are_in_an_attribute(m: ModuleType) -> None:
    user = m.User.parse({"z": [1, {"y": None}], "fullName": "Ada", "n": None})
    assert user.name == "Ada" and user.extra == {"z": [1, {"y": None}], "n": None} and list(user.extra) == ["z", "n"]
    assert user == m.User(name="Ada", extra={"z": [1, {"y": None}], "n": None})
    assert user.dump() == {"fullName": "Ada", "z": [1, {"y": None}], "n": None}
    assert user.dump_json() == b'{"fullName":"Ada","z":[1,{"y":null}],"n":null}'
    for found in (m.User.parse(user), m.User.parse_json(user.dump_json())):
        assert found == user and found.extra is not user.extra


def test_the_extra_keys_are_a_part_of_the_value(m: ModuleType) -> None:
    first, second = m.User(name="Ada"), m.User(name="Ada")
    assert first.extra == {} and first.extra is not second.extra
    second.extra["a"] = 1
    assert first != second and repr(second) == "User(name='Ada', extra={'a': 1})"
    for found in (copy.copy(second), copy.deepcopy(second), pickle.loads(pickle.dumps(second))):
        assert found == second
    assert copy.deepcopy(second).extra is not second.extra
    assert m.Empty.parse({}).extra == {} and m.Empty(extra={"a": 1}).dump() == {"a": 1}


def test_each_text_is_an_extra_key(m: ModuleType) -> None:
    keys = dict.fromkeys(KEYS, 1)
    text = b'{"__proto__":1,"constructor":1,"":1,"10":1,"2":1}'
    for found in (m.Empty.parse(keys), m.Empty.parse_json(text)):
        assert found.extra == keys and list(found.extra) == KEYS
        assert found.dump() == keys and found.dump_json() == text


@pytest.mark.parametrize("value", [date(2026, 1, 31), datetime.now(timezone.utc), Decimal(1), timedelta(1), b"a", float("nan"), {1}, [date(2026, 1, 31)]])
def test_an_extra_key_has_a_json_value(m: ModuleType, value: Any) -> None:
    keys = {"a": 1, "b": value}
    assert issues(m.Empty.parse, keys) == [(("b",), "type")]
    for run in (m.Empty.parse, m.Empty.dump, m.Empty.dump_json):
        assert issues(run, m.Empty(extra=keys)) == [(("b",), "type")]


@pytest.mark.parametrize("extra", [None, [("a", 1)], "a", {1: 2}, {"a": 1, None: 2}])
def test_the_attribute_is_a_dict_with_text_keys(m: ModuleType, extra: Any) -> None:
    for run in (m.User.parse, m.User.dump, m.User.dump_json):
        assert issues(run, m.User(name="Ada", extra=extra)) == [((), "type")]
    assert issues(m.Team.dump, m.Team(users=[m.User(name="Ada", extra=extra)])) == [(("users", 0), "type")]


def test_an_extra_key_cannot_have_the_key_or_the_name_of_a_field(m: ModuleType) -> None:
    assert issues(m.User.parse, {"fullName": "Ada", "name": "Bob"}) == [(("name",), "extra")]
    for key in ("name", "fullName", "at"):
        wrong = m.User(name="Ada", extra={"a": 1, key: "Bob"})
        for run in (m.User.parse, m.User.dump, m.User.dump_json):
            assert issues(run, wrong) == [((key,), "extra")]
        assert issues(m.Team.dump, m.Team(users=[m.User(name="Bob"), wrong])) == [(("users", 1, key), "extra")]
        assert issues(m.Team.dump, m.Team(users=[], byName={"a b": wrong})) == [(("byName", "a b", key), "extra")]
    pet = m.Dog(name="Rex", extra={"dogName": "Max"})
    assert issues(m.Team.dump, m.Team(users=[], pet=pet)) == [(("pet", "dogName"), "extra")]


def test_the_extra_keys_of_nested_types(m: ModuleType) -> None:
    team = m.Team(users=[m.User(name="Ada", extra={"x": 1})], byName={"a": m.User(name="Bob", extra={"y": [2]})}, pet=m.Dog(name="Rex", extra={"z": None}))
    wire = {"users": [{"fullName": "Ada", "x": 1}], "byName": {"a": {"fullName": "Bob", "y": [2]}}, "pet": {"kind": "dog", "dogName": "Rex", "z": None}}
    assert team.dump() == wire
    assert m.Team.parse(wire) == m.Team.parse_json(team.dump_json()) == m.Team.parse(team) == team


def test_omit_keeps_the_value_of_the_removed_field(m: ModuleType) -> None:
    found = m.Anonymous.parse({"fullName": "Ada"})
    assert found.extra == {"fullName": "Ada"} and found.dump() == {"fullName": "Ada"}


def test_a_field_extra_needs_no_other_name_without_the_option(m: ModuleType) -> None:
    assert m.Meta(extra=1).dump() == {"extra": 1}


def test_the_limits_count_the_extra_keys(m: ModuleType) -> None:
    def nested(levels: int) -> dict[str, Any]:
        value: list[Any] = []
        for _ in range(levels - 2):
            value = [value]
        return {"a": value}

    assert m.Empty.parse(nested(128)).dump() == nested(128)
    shared = [None] * 5_000_000
    for keys, code in ((nested(129), "depth"), ({"a": shared, "b": shared}, "size")):
        assert issues(m.Empty.parse, keys) == issues(m.Empty.dump, m.Empty(extra=keys)) == [((), code)]


def test_many_extra_keys(m: ModuleType) -> None:
    keys = {f"k{n}": n for n in range(100_000)}
    text = json.dumps(keys, separators=(",", ":"))
    assert m.Empty.parse(keys).extra == m.Empty.parse_json(text).extra == keys
    assert m.Empty(extra=keys).dump_json().decode() == text
