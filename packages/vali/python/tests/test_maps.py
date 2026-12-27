from __future__ import annotations

import copy
import json
import pickle
from datetime import date
from decimal import Decimal
from types import ModuleType
from typing import Any

import pytest
from conftest import Generate
from test_objects import issues

SCHEMA = """
type Prices = Map<Decimal>

type Counts = Map<Int?> @length(max: 100000)

type Days = Map<Date[]>[]

type Dog {
  name String @alias("dogName")
}

type Dogs = Map<Dog>

type Shop {
  dogs Map<Dog>
  dict Map<Int>      @default({})
  str  Map<Map<Int>> @optional
}

type Tree {
  nodes Map<Tree>
}
"""
DAY = date(2026, 1, 31)
KEYS = ["__proto__", "constructor", "", "10", "2"]


@pytest.fixture(scope="module")
def m(generate: Generate) -> ModuleType:
    return generate(SCHEMA)


def test_a_map_has_each_function(m: ModuleType) -> None:
    assert m.Prices == dict[str, Decimal]
    prices = {"b": Decimal("1.50"), "a": Decimal(2)}
    for found in (m.PricesType.parse({"b": "1.50", "a": 2}), m.PricesType.parse_json('{"b": "1.50", "a": 2}'), m.PricesType.dump(prices)):
        assert found == prices and list(found) == ["b", "a"] and found is not prices
    assert m.PricesType.dump_json(prices) == b'{"b":"1.50","a":"2"}'
    assert m.PricesType.json_schema(output=True)[0]["$defs"]["Prices"]["type"] == "object"


def test_each_text_is_a_key(m: ModuleType) -> None:
    counts = dict.fromkeys(KEYS, 1)
    text = m.CountsType.dump_json(counts)
    assert text == b'{"__proto__":1,"constructor":1,"":1,"10":1,"2":1}'
    for found in (m.CountsType.parse(counts), m.CountsType.parse_json(text), m.CountsType.dump(counts)):
        assert found == counts and list(found) == KEYS


@pytest.mark.parametrize("key", [1, None, b"a", ("a",), "\ud800"])
def test_a_key_that_is_not_a_text_is_an_issue(m: ModuleType, key: Any) -> None:
    for run in (m.CountsType.parse, m.CountsType.dump, m.CountsType.dump_json):
        assert issues(run, {"a": 1, key: 1}) == [((), "type")]
    assert issues(m.Shop.parse, {"dogs": {}, "str": {"a": {key: 1}}}) == [(("str", "a"), "type")]


def test_a_map_has_the_values_of_the_language(m: ModuleType) -> None:
    assert m.DaysType.parse([{"a": ["2026-01-31", DAY]}, {}]) == [{"a": [DAY, DAY]}, {}]
    assert m.DaysType.dump_json([{"a": [DAY]}]) == b'[{"a":["2026-01-31"]}]'
    assert issues(m.DaysType.dump_json, [{"a": [DAY, "x"]}]) == [((0, "a", 1), "type")]
    rex = m.Dog(name="Rex")
    dogs = m.DogsType.parse({"a": {"dogName": "Rex"}, "b": rex})
    assert dogs == {"a": rex, "b": rex} and type(dogs["a"]) is m.Dog and dogs["b"] is not rex
    assert m.DogsType.dump(dogs) == {"a": {"dogName": "Rex"}, "b": {"dogName": "Rex"}}
    assert issues(m.DogsType.dump, {"a b": m.Dog(name=3)}) == [(("a b", "dogName"), "type")]


def test_a_field_with_a_map(m: ModuleType) -> None:
    shop = m.Shop(dogs={"a": m.Dog(name="Rex")})
    assert shop.dict == {} and shop.dict is not m.Shop(dogs={}).dict
    assert m.Shop.parse(shop) == shop == m.Shop.parse_json(shop.dump_json()) == copy.deepcopy(shop) == pickle.loads(pickle.dumps(shop))
    assert shop.dump() == {"dogs": {"a": {"dogName": "Rex"}}, "dict": {}}


def test_the_depth_limit_counts_the_maps(m: ModuleType) -> None:
    def nested(levels: int) -> dict[str, Any]:
        value: dict[str, Any] = {"nodes": {}}
        for _ in range(levels // 2 - 1):
            value = {"nodes": {"a": value}}
        return value

    assert m.Tree.parse(nested(128)) == m.Tree.parse_json(json.dumps(nested(128)))
    assert issues(m.Tree.parse, nested(130)) == issues(m.Tree.parse_json, json.dumps(nested(130))) == [((), "depth")]


def test_a_large_map(m: ModuleType) -> None:
    counts = {f"k{n}": n for n in range(100_000)}
    text = json.dumps(counts, separators=(",", ":"))
    assert m.CountsType.parse(counts) == m.CountsType.parse_json(text) == counts
    assert m.CountsType.dump_json(counts).decode() == text
    assert issues(m.CountsType.parse, {**counts, "more": "x"}) == [((), "length")]
