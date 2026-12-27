from __future__ import annotations

from datetime import date
from types import ModuleType

import pytest
from conftest import Generate
from test_objects import issues

SCHEMA = """
enum Role {
  admin
  guest
}

/// A code of a product.
type Sku = String @pattern("^[A-Z]{3}$")

type Tags = String[] @length(max: 2)

type Days = Date?[][]

type Roles = Role[]

type Dog {
  name String @alias("dogName")
}

type Dogs = Dog?[]

type Kennel = Dogs[]

type Shop {
  sku    Sku
  days   Days
  roles  Roles?
  kennel Kennel @default([])
  other  Sku[]  @optional
}
"""
DAY = date(2026, 1, 31)


@pytest.fixture(scope="module")
def m(generate: Generate) -> ModuleType:
    return generate(SCHEMA)


def test_a_named_type_has_each_function(m: ModuleType) -> None:
    assert m.Tags == list[str] and m.Sku is str
    assert m.TagsType.parse(["a"]) == m.TagsType.parse_json('["a"]') == m.TagsType.dump(["a"]) == ["a"]
    assert m.TagsType.dump_json(["a"]) == b'["a"]'
    assert issues(m.TagsType.parse, ["a", "b", "c"]) == [((), "length")]
    assert issues(m.TagsType.parse, ["a", 1]) == [((1,), "type")]
    assert m.SkuType.parse("ABC") == "ABC"
    assert m.SkuType.dump_json("ABC") == b'"ABC"'
    assert issues(m.SkuType.parse, "abc") == [((), "pattern")]
    assert m.TagsType.json_schema()[0]["$defs"] == {"Tags": {"type": "array", "items": {"type": "string"}, "maxItems": 2}}


def test_each_level_has_the_values_of_the_language(m: ModuleType) -> None:
    assert m.DaysType.parse([["2026-01-31", None], [DAY]]) == [[DAY, None], [DAY]]
    assert m.DaysType.dump_json([[DAY, None], []]) == b'[["2026-01-31",null],[]]'
    assert m.RolesType.parse(["admin"])[0] is m.Role.admin
    assert m.RolesType.dump([m.Role.admin]) == ["admin"]
    rex = m.Dog(name="Rex")
    kennel = m.KennelType.parse([[{"dogName": "Rex"}, None, rex], []])
    assert kennel == [[rex, None, rex], []] and type(kennel[0][0]) is m.Dog and kennel[0][2] is not rex
    assert m.KennelType.dump(kennel) == [[{"dogName": "Rex"}, None, {"dogName": "Rex"}], []]


def test_a_wrong_value_has_its_place_in_each_level(m: ModuleType) -> None:
    assert issues(m.DaysType.parse, [[None], [DAY, "x"]]) == [((1, 1), "type")]
    for run in (m.DaysType.dump, m.DaysType.dump_json):
        assert issues(run, [[DAY], ["x"]]) == [((1, 0), "type")]
        assert issues(run, [None]) == [((0,), "null_not_allowed")]
        assert issues(run, {}) == [((), "type")]
    assert issues(m.KennelType.dump, [[None], [m.Dog(name=3)]]) == [((1, 0, "dogName"), "type")]


def test_a_field_of_a_named_type(m: ModuleType) -> None:
    shop = m.Shop.parse({"sku": "ABC", "days": [["2026-01-31"]], "roles": None, "other": ["DEF"]})
    assert shop == m.Shop(sku="ABC", days=[[DAY]], roles=None, other=["DEF"])
    assert shop.kennel == [] and shop.kennel is not m.Shop(sku="ABC", days=[], roles=None).kennel
    assert m.Shop.parse(shop) == shop
    shop.other = ["def"]
    assert issues(m.Shop.parse, shop) == [(("other", 0), "pattern")]
