from __future__ import annotations

import copy
import gc
import json
import math
import pickle
import weakref
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone, tzinfo
from decimal import Decimal
from types import ModuleType

import pytest
from conftest import Generate

import vali
from vali import UNSET, ValidationError

SCHEMA = """
enum Role {
  admin
  guest
}

type Status = "active" | "off"

type Pet = Cat | Dog

type Cat {
  kind  "cat"
  lives Int @default(9) @range(min: 1)
}

type Dog {
  kind "dog"
  name String @alias("dogName")
  nick String @optional @alias("nickName")
}

type User {
  name   String   @length(1, 20)
  email  String   @pattern("@")
  age    Int?     @optional
  note   String?  @optional
  role   Role     @default(guest)
  status Status   @default("active")
  tags   String[] @default([])
  pets   Pet[]    @default([])
  made   DateTime @default(now())
}

type Node {
  value Int
  next  Node? @optional
  other Json  @optional
}
"""


@pytest.fixture(scope="module")
def m(generate: Generate) -> ModuleType:
    return generate(SCHEMA)


ADA = {"name": "Ada", "email": "a@b.co"}


def issues(run: object, *arguments: object, **options: object) -> list[tuple[tuple[str | int, ...], str]]:
    with pytest.raises(ValidationError) as caught:
        run(*arguments, **options)  # type: ignore[operator]
    return [(issue.path, issue.code) for issue in caught.value.issues]


def test_parse_json_gives_a_typed_object_with_its_defaults(m: ModuleType) -> None:
    user = m.User.parse_json(b'{"name": "Ada", "email": "a@b.co"}')
    assert type(user) is m.User
    assert (user.name, user.role, user.status, user.tags, user.pets) == ("Ada", m.Role.guest, "active", [], [])
    assert user.note is UNSET and user.age is UNSET
    assert user.made.tzinfo is timezone.utc
    assert m.User.parse_json('{"name": "Ada", "email": "a@b.co", "note": null}').note is None
    assert list(json.loads(user.dump_json())) == ["name", "email", "role", "status", "tags", "pets", "made"]


def test_the_constructor_does_not_check_and_dump_checks_only_the_types(m: ModuleType) -> None:
    user = m.User(name="", email="no", made=datetime(2026, 1, 2, tzinfo=timezone.utc))
    assert user.dump()["email"] == "no"
    assert json.loads(user.dump_json())["name"] == ""
    assert issues(m.User.parse, user) == [(("name",), "length"), (("email",), "pattern")]
    user.name = 5
    assert issues(user.dump) == issues(user.dump_json) == [(("name",), "type")]
    with pytest.raises(TypeError):
        m.User("Ada", "a@b.co")
    with pytest.raises(TypeError):
        m.User(name="Ada")
    with pytest.raises(AttributeError):
        user.other = 1


def test_a_fresh_default_is_not_shared(m: ModuleType) -> None:
    first, second = m.User(**ADA), m.User(**ADA)
    first.tags.append("x")
    assert second.tags == []
    assert first.made.tzinfo is timezone.utc


def test_an_attribute_that_is_not_set_is_a_missing_field(m: ModuleType) -> None:
    user = m.User(**ADA)
    del user.name
    assert issues(m.User.parse, user) == [(("name",), "required")]
    assert "name=" not in repr(user)


def test_equality_text_and_hash(m: ModuleType) -> None:
    cat = m.Cat(lives=3)
    assert cat == m.Cat(lives=3) and cat != m.Cat(lives=4) and cat != {"kind": "cat", "lives": 3}
    assert m.Dog(name="a") != cat
    assert repr(cat) == "Cat(kind='cat', lives=3)"
    assert repr(m.Node(value=1)) == "Node(value=1)"
    with pytest.raises(TypeError):
        hash(cat)
    node = m.Node(value=1)
    node.next = node
    assert repr(node) == "Node(value=1, next=...)"
    assert copy.deepcopy(cat) == cat and pickle.loads(pickle.dumps(cat)) == cat


def test_an_instance_runs_all_rules_and_gives_a_new_instance(m: ModuleType) -> None:
    cat = m.Cat(lives=3)
    user = m.User(**ADA, pets=[cat, {"kind": "dog", "dogName": "Rex"}])
    parsed = m.User.parse(user)
    assert parsed is not user and parsed.pets[0] is not cat
    assert parsed.pets == [cat, m.Dog(name="Rex")]
    cat.lives = 0
    assert issues(m.User.parse, user) == [(("pets", 0, "lives"), "range")]
    assert m.User.parse(user, shape_only=True).pets[0].lives == 0
    assert issues(m.User.parse, cat) == [((), "type")]


def test_a_subclass_goes_in_and_comes_out(m: ModuleType) -> None:
    class Lion(m.Cat):  # type: ignore[misc, name-defined]
        def roar(self) -> str:
            return f"{self.lives}!"

    for lion in (Lion.parse({"kind": "cat"}), Lion.parse_json('{"kind": "cat"}'), Lion.parse(m.Cat())):
        assert type(lion) is Lion and lion.roar() == "9!"
    assert type(m.Cat.parse(Lion())) is m.Cat
    assert type(m.PetType.parse(Lion())) is m.Cat
    # An instance has the names of the fields, and a dict has the keys of the JSON.
    dog = m.Dog(name="Rex", nick="R")
    assert m.PetType.parse(dog) == dog == m.Dog.parse({"kind": "dog", "dogName": "Rex", "nickName": "R"})
    assert issues(m.Dog.parse, {"kind": "dog", "dogName": "Rex", "nick": "R"}) == [(("nick",), "extra")]
    assert Lion(lives=2).dump() == {"kind": "cat", "lives": 2}


def test_a_union_an_enum_and_a_literal_have_a_type_object(m: ModuleType) -> None:
    assert m.PetType.parse({"kind": "cat", "lives": 7}) == m.Cat(lives=7)
    assert m.PetType.parse_json('{"kind": "dog", "dogName": "Rex"}') == m.Dog(name="Rex")
    assert m.PetType.dump(m.Dog(name="Rex")) == {"kind": "dog", "dogName": "Rex"}
    assert m.PetType.dump_json(m.Cat()) == b'{"kind":"cat","lives":9}'
    assert m.RoleType.parse("admin") is m.Role.admin and m.RoleType.parse(m.Role.admin) is m.Role.admin
    assert type(m.RoleType.dump(m.Role.admin)) is str
    assert m.StatusType.parse_json('"off"') == "off" and m.StatusType.dump_json("off") == b'"off"'


def test_the_discriminator_of_another_member_does_not_select_it(m: ModuleType) -> None:
    cat = m.Cat()
    cat.kind = "dog"
    assert issues(m.PetType.parse, cat) == issues(m.PetType.dump, cat) == [(("kind",), "discriminator")]


def test_a_union_of_one_type(generate: Generate) -> None:
    module = generate("type One = A\n\ntype A {\n  x Int\n}\n\ntype Holder {\n  one One\n}\n")
    one = module.OneType.parse({"x": 1})
    assert type(one) is module.A and module.Holder.parse({"one": one}).one == one


def test_the_types_table_has_each_type(m: ModuleType) -> None:
    assert set(m.__types__) == {"Role", "Status", "Pet", "Cat", "Dog", "User", "Node"}
    assert all(isinstance(target, vali.Type) and target.name == name for name, target in m.__types__.items())
    assert m.__types__["User"].parse(ADA).name == "Ada"
    assert repr(m.__types__["User"]) == "<Type User>"
    assert m.__types__["Pet"] is m.PetType and m.__types__["Role"] is m.RoleType
    assert m.__types__["User"] is m.User.__type__


def test_json_schema(m: ModuleType, generate: Generate) -> None:
    schema, gaps = m.PetType.json_schema()
    assert set(schema["$defs"]) >= {"Cat", "Dog"} and gaps == []
    required = [m.Cat.json_schema(output)[0]["$defs"]["Cat"]["required"] for output in (False, True)]
    assert required == [["kind"], ["kind", "lives"]]
    span = generate("type Span {\n  low Int\n  high Int\n  @@check(low <= high)\n}\n").Span
    [gap] = span.json_schema()[1]
    assert isinstance(gap, vali.Gap) and (gap.type_name, gap.field, gap.rule) == ("Span", None, "@@check") and gap.reason


def test_an_issue_has_no_value_and_the_error_can_be_pickled(m: ModuleType) -> None:
    secret = "correct horse battery staple"
    with pytest.raises(ValueError) as caught:
        m.User.parse({"name": secret, "email": secret, "pets": [{"kind": secret}]})
    error = caught.value
    assert isinstance(error, ValidationError)
    assert error.__context__ is None and error.__cause__ is None
    assert [(issue.path, issue.code) for issue in error.issues] == [(("name",), "length"), (("email",), "pattern"), (("pets", 0, "kind"), "discriminator")]
    assert str(error).splitlines()[0] == f"name: {error.issues[0].message}" and str(error).splitlines()[2].startswith("pets[0].kind: ")
    assert len(str(error).splitlines()) == 3
    assert error.issues[0].parameters == {"min": 1, "max": 20, "actual": len(secret)}
    assert secret not in str(error) + repr(error) + repr(error.__dict__)
    again = pickle.loads(pickle.dumps(error))
    assert again.issues == error.issues and str(again) == str(error)


def test_json_that_cannot_be_read_is_an_issue(m: ModuleType) -> None:
    assert issues(m.User.parse_json, b'"\xff"')[0][1] == "json"
    assert issues(m.User.parse_json, '"\ud800"')[0][1] == "json"
    with pytest.raises(TypeError):
        m.User.parse_json(5)
    with pytest.raises(TypeError):
        m.User.parse_json(ADA)


def test_a_wrong_python_type_is_an_issue_at_its_path(m: ModuleType) -> None:
    assert issues(m.User.parse, {**ADA, "tags": ["a", object()]}) == [(("tags", 1), "type")]
    assert issues(m.User.parse, {**ADA, "tags": {"a"}}) == [(("tags",), "type")]
    assert issues(m.User.parse, {**ADA, "name": "\ud800"}) == [(("name",), "type")]
    keys: dict[object, object] = {5: 1}
    keys.update(ADA.items())
    assert issues(m.User.parse, keys) == [((), "type")]
    assert issues(m.User.parse, None) == [((), "null_not_allowed")]
    assert issues(m.User.parse, 5) == issues(m.User.parse, [ADA]) == [((), "type")]
    assert issues(m.Node.parse, {"value": 1, "other": {"a": [object()]}})[0][0][0] == "other"
    assert m.User.parse({**ADA, "tags": ("a", "b")}).tags == ["a", "b"]


def test_a_cycle_ends_in_the_depth_issue(m: ModuleType) -> None:
    node = m.Node(value=1)
    node.next = node
    for run in (m.Node.parse, m.Node.dump, m.Node.dump_json):
        assert issues(run, node) == [((), "depth")]
    keys: dict[str, object] = {"value": 1}
    keys["next"] = keys
    assert issues(m.Node.parse, keys) == [((), "depth")]
    items: list[object] = []
    items.append(items)
    assert issues(m.Node.parse, {"value": 1, "other": items}) == [((), "depth")]


def test_too_many_values_end_in_the_size_issue(m: ModuleType) -> None:
    shared = [None] * 5_000_000
    # Each place of a shared child counts.
    for other in ([None] * 10_000_001, [shared, shared], {"a": shared, "b": tuple(shared)}):
        assert issues(m.Node.parse, {"value": 1, "other": other}) == [((), "size")]
        assert issues(m.Node.dump, m.Node(value=1, other=other)) == [((), "size")]


def test_a_result_has_a_limit_of_issues(m: ModuleType) -> None:
    user = {**ADA, "tags": [5] * 1_001}
    wanted = [(("tags", index), "type") for index in range(1_000)]
    assert issues(m.User.parse, user) == wanted
    assert issues(m.User.parse_json, json.dumps(user)) == wanted


def test_the_mode_of_one_call_replaces_the_mode_of_the_settings(m: ModuleType, generate: Generate) -> None:
    assert issues(m.Cat.parse, {"kind": "cat", "lives": "3"}) == [(("lives",), "type")]
    assert m.Cat.parse({"kind": "cat", "lives": "3"}, mode="lax").lives == 3
    lax = generate(SCHEMA, "lax")
    assert lax.Cat.parse({"kind": "cat", "lives": "3"}).lives == 3
    assert issues(lax.Cat.parse, {"kind": "cat", "lives": "3"}, mode="strict") == [(("lives",), "type")]
    with pytest.raises(ValueError, match="strict"):
        m.Cat.parse({}, mode="loose")


def test_an_error_of_the_code_of_a_value_goes_to_the_caller(m: ModuleType) -> None:
    class Broken(m.Cat):  # type: ignore[misc, name-defined]
        @property
        def lives(self) -> int:
            raise RuntimeError("broken")

        @lives.setter
        def lives(self, value: int) -> None: ...

    with pytest.raises(RuntimeError, match="broken"):
        m.Cat.parse(Broken())


def test_an_attribute_error_of_a_property_goes_to_the_caller(m: ModuleType) -> None:
    class Broken(m.Cat):  # type: ignore[misc, name-defined]
        @property
        def lives(self) -> int:
            raise AttributeError("no heart")

        @lives.setter
        def lives(self, value: int) -> None: ...

    for run in (m.Cat.parse, m.PetType.parse, m.Cat.dump):
        with pytest.raises(AttributeError, match="no heart"):
            run(Broken())


def test_an_error_of_a_key_or_a_time_zone_goes_to_the_caller(m: ModuleType, generate: Generate) -> None:
    class Key:
        def __hash__(self) -> int:
            return hash("kind")

        def __eq__(self, other: object) -> bool:
            raise RuntimeError("broken")

    with pytest.raises(RuntimeError, match="broken"):
        m.PetType.parse({Key(): "cat"})

    class Zone(tzinfo):
        def utcoffset(self, at: datetime | None) -> timedelta:
            raise RuntimeError("broken")

        def dst(self, at: datetime | None) -> None:
            return None

        def tzname(self, at: datetime | None) -> None:
            return None

    with pytest.raises(RuntimeError, match="broken"):
        generate("type Box {\n  at DateTime\n}\n").Box.parse({"at": datetime(2026, 1, 2, tzinfo=Zone())})


def test_the_text_of_an_error_has_one_line_for_each_issue() -> None:
    texts = {
        ("a", 0, "b_1"): "a[0].b_1: wrong",
        ("a\nb: fine", "x"): '["a\\nb: fine"].x: wrong',
        ("a", 'q"\u2028é'): 'a["q\\"\\u2028\\u00e9"]: wrong',
        ("", "1"): '[""]["1"]: wrong',
        (): "wrong",
    }
    for path, text in texts.items():
        assert str(vali.Issue(path, "type", {}, "wrong")) == text


def test_unset_is_one_falsy_object() -> None:
    assert not UNSET and repr(UNSET) == "UNSET" and type(UNSET) is vali.Unset
    assert pickle.loads(pickle.dumps(UNSET)) is UNSET and copy.deepcopy(UNSET) is UNSET


def test_unset_in_a_field_that_is_not_optional_is_an_issue(m: ModuleType) -> None:
    assert issues(m.Cat.parse, m.Cat(lives=UNSET)) == [(("lives",), "type")]


def test_a_module_of_another_format_says_to_generate_again() -> None:
    with pytest.raises(RuntimeError, match="generate it again"):
        vali.Module(format=99, mode="strict", classes=[], schema="")


def test_the_extra_of_the_settings(generate: Generate) -> None:
    schema = "type Open {\n  x Int\n  @@extra(ignore)\n}\ntype Plain {\n  x Int\n  open Open? @optional\n}\n"
    module = generate(schema, settings='extra = "forbid"')
    assert issues(module.Plain.parse, {"x": 1, "y": 2, "open": {"x": 1, "y": 2}}) == [(("y",), "extra")]
    assert module.Plain.parse({"x": 1, "y": 2}, shape_only=True).dump() == {"x": 1}
    assert module.Plain.json_schema()[0]["$defs"]["Plain"]["additionalProperties"] is False
    assert generate(schema).Plain.parse({"x": 1, "y": 2}).dump() == {"x": 1}


def test_a_module_with_no_extra_ignores_an_unknown_key() -> None:
    class Cat(vali.Object):
        __slots__ = ("lives",)

        def __init__(self, lives: int) -> None:
            self.lives = lives

    vali.Module(format=1, mode="strict", classes=[Cat], schema="type Cat {\n  lives Int\n}\n")
    assert Cat.parse({"lives": 1, "x": 2}).dump() == {"lives": 1}
    with pytest.raises(ValueError, match="forbid"):
        vali.Module(format=1, mode="strict", extra="allow", classes=[Cat], schema="type Cat {\n  lives Int\n}\n")


@pytest.mark.parametrize("count", [5, 5000])
def test_too_many_items_give_one_issue(generate: Generate, count: int) -> None:
    module = generate("type Few {\n  v Int[] @length(max: 2)\n}\n")
    assert issues(module.Few.parse, {"v": ["a"] * count}) == [(("v",), "length")]
    assert issues(module.Few.parse_json, json.dumps({"v": ["a"] * count})) == [(("v",), "length")]


def test_a_large_object_with_a_key_two_times(m: ModuleType) -> None:
    keys = ",\n".join(f'"k{n}": {n}' for n in range(100_000))
    assert len(m.Node.parse_json(f'{{"value": 1, "other": {{{keys}}}}}').other) == 100_000
    with pytest.raises(vali.ValidationError) as caught:
        m.Node.parse_json(f'{{"value": 1, "other": {{{keys},\n"\\u006b0": 1}}}}')
    [issue] = caught.value.issues
    assert (issue.path, issue.code, issue.parameters["line"], issue.parameters["column"]) == ((), "json", 100_001, 1)
    assert "k0" not in issue.message


def test_several_threads_use_one_type(m: ModuleType) -> None:
    data = json.dumps({**ADA, "pets": [{"kind": "cat", "lives": n + 1} for n in range(200)]})

    def work(_: int) -> int:
        return sum(pet.lives for pet in m.User.parse(m.User.parse_json(data).dump()).pets)

    with ThreadPoolExecutor(8) as pool:
        assert set(pool.map(work, range(64))) == {20100}


def test_a_module_that_is_not_in_use_is_freed() -> None:
    class Cat(vali.Object):
        __slots__ = ("lives",)

    module = vali.Module(format=1, mode="strict", classes=[Cat], schema="type Cat {\n  lives Int\n}\n")
    Cat.__type__ = module.type("Cat")
    alive = weakref.ref(Cat)
    del Cat, module
    gc.collect()
    assert alive() is None


def test_a_number_that_python_cannot_hold_is_an_issue(m: ModuleType) -> None:
    text = '{"value": 1, "other": {"a": [1, %s]}}'
    assert m.Node.parse_json(text % "2.5").other == {"a": [1, 2.5]}
    assert m.Node.parse_json(text % 2**70).other == {"a": [1, 2**70]}
    assert issues(m.Node.parse_json, text % "1e999") == [(("other", "a", 1), "type")]
    assert issues(m.Node.parse_json, text % ("9" * 5000)) == [(("other", "a", 1), "type")]
    for wrong in (math.nan, math.inf, Decimal("NaN")):
        assert issues(m.Node.parse, {"value": wrong}) == [(("value",), "type")]


def test_the_result_of_an_operator_is_a_class_of_its_own(generate: Generate) -> None:
    module = generate("type User {\n  id Int\n  name String?\n  age Int @default(1)\n}\ntype UserPatch = Partial<Omit<User, id>>\ntype UserName = Pick<User, id, name>\n")
    patch = module.UserPatch(name=None)
    assert patch.name is None and patch.age is UNSET
    assert patch.dump() == {"name": None}
    assert module.UserPatch.parse_json(b"{}").dump() == {}
    assert not isinstance(patch, module.User) and not hasattr(patch, "id")
    assert module.UserName.parse({"id": 1, "name": "Ada"}).dump() == {"id": 1, "name": "Ada"}
    assert issues(module.UserName.parse, {}) == [(("id",), "required"), (("name",), "required")]
