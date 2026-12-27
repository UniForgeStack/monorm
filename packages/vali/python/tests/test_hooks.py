from __future__ import annotations

import gc
import itertools
import json
import subprocess
import sys
import warnings
from collections.abc import Callable
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest
from conftest import Generate, write

from vali import Issue, ValidationError

SCHEMA = """
type Item {
  tags String[] @hook("noTags")
  data Json
}
type User {
  name String @alias("userName")
  item Item
  @@hook("goodUser")
}
type Plain {
  x Int @range(min: 1)
}
"""
USER = {"userName": "Ada", "item": {"tags": ["a"], "data": {"k": [1]}}}
Hook = Callable[[Any, Any], object]


def nothing(value: object, context: object) -> None:
    return None


@pytest.fixture
def make(generate: Generate, monkeypatch: pytest.MonkeyPatch) -> Callable[..., Any]:
    """A function that gives the generated module with these functions as its hooks."""

    def run(no_tags: Hook = nothing, good_user: Hook = nothing) -> Any:
        hooks = ModuleType("some_hooks")
        hooks.__dict__.update(no_tags=no_tags, good_user=good_user)
        monkeypatch.setitem(sys.modules, "some_hooks", hooks)
        return generate(SCHEMA, hooks="some_hooks")

    return run


def test_a_hook_gets_the_value_and_the_context(make: Callable[..., Any]) -> None:
    seen: list[tuple[Any, object]] = []

    def see(value: object, context: object) -> None:
        seen.append((value, context))

    module = make(see, see)
    context = object()
    user = module.User.parse(USER, context=context)
    assert [value for value, _ in seen] == [["a"], user]
    assert type(seen[1][0]) is module.User and type(seen[1][0].item) is module.Item
    assert all(given is context for _, given in seen)
    seen.clear()
    module.User.parse_json(b'{"userName": "Ada", "item": {"tags": [], "data": 1}}')
    assert [given for _, given in seen] == [None, None]
    seen.clear()
    assert module.User.parse(user) == user
    assert len(seen) == 2
    # The class that a program makes gets the value, and the hook gets the class of the schema.
    seen.clear()
    admin: Any = type("Admin", (module.User,), {"__slots__": ()})
    assert type(admin.parse(USER)) is admin
    assert type(seen[1][0]) is module.User


def test_a_change_that_a_hook_makes_is_not_in_the_value(make: Callable[..., Any]) -> None:
    def tags(value: Any, context: object) -> None:
        value.append("b")

    def user(value: Any, context: object) -> None:
        assert value.item.tags == ["a"]
        value.name = "Bob"
        value.item.tags.clear()
        value.item.data["k"].append(2)

    module = make(tags, user)
    data = module.User.parse(USER)
    for value in (data, module.User.parse(data)):
        assert (value.name, value.item.tags, value.item.data) == ("Ada", ["a"], {"k": [1]})
    assert USER["item"] == {"tags": ["a"], "data": {"k": [1]}}


def test_a_change_in_an_argument_reaches_no_other_hook(generate: Generate, monkeypatch: pytest.MonkeyPatch) -> None:
    seen: list[str] = []

    def change(value: Any, context: object) -> list[Issue]:
        seen.append(repr(value))
        value.points["b"] = 2
        value.pets[0].name = "Bob"
        value.pets[0].kind = "cat"
        value.extra["more"].append(3)
        value.pets.clear()
        return [Issue(("pets", 0, "name"), "taken", {}, "no")] if len(seen) == 4 else []

    monkeypatch.setitem(sys.modules, "some_hooks", ModuleType("some_hooks"))
    monkeypatch.setattr(sys.modules["some_hooks"], "change", change, raising=False)
    schema = """
type Cat {
  kind "cat"
  name String
}
type Dog {
  kind "dog"
  name String @alias("dogName")
}
type Pet = Cat | Dog
type Owner {
  pets   Pet[]
  points Map<Int>
  note   String?
  size   Int      @optional
  @@extra(allow)
  @@hook("change")
  @@hook("change")
}
"""
    module = generate(schema, hooks="some_hooks")
    data = {"pets": [{"kind": "dog", "dogName": "Rex"}], "points": {"a": 1}, "note": None, "more": [1, 2]}
    owner = module.Owner.parse(data)
    assert seen == [repr(owner)] * 2
    assert owner.dump() == data
    # The name of the issue comes from the member that the value had before the change.
    with pytest.raises(ValidationError) as error:
        module.Owner.parse(data)
    assert [issue.path for issue in error.value.issues] == [("pets", 0, "dogName")]


def test_the_arguments_of_all_hooks_have_one_limit(generate: Generate, monkeypatch: pytest.MonkeyPatch) -> None:
    calls = 0

    def node(value: object, context: object) -> None:
        nonlocal calls
        calls += 1

    hooks = ModuleType("some_hooks")
    hooks.__dict__.update(node=node)
    monkeypatch.setitem(sys.modules, "some_hooks", hooks)
    text = 'type Node {\n  next Node? @optional\n  items Int[] @default([])\n  @@hook("node")\n}\n'
    module: Any = generate(text, hooks="some_hooks")

    def deep(levels: int, count: int) -> dict[str, Any]:
        value: dict[str, Any] = {"items": list(range(count))}
        for _ in range(levels - 1):
            value = {"next": value, "items": []}
        return value

    for parse, form in ((module.Node.parse, lambda value: value), (module.Node.parse_json, json.dumps)):
        for levels, count in ((1, 200_000), (60, 100)):
            calls = 0
            assert module.Node.dump(parse(form(deep(levels, count)))) == deep(levels, count)
            assert calls == levels
        calls = 0
        # 60 arguments with 200,000 integers each are more than 10,000,000 values.
        with pytest.raises(ValidationError) as caught:
            parse(form(deep(60, 200_000)))
        assert [(issue.path, issue.code) for issue in caught.value.issues] == [((), "size")]
        assert calls == 0


def test_an_issue_is_as_the_hook_gives_it(make: Callable[..., Any]) -> None:
    parameters = {"allowed": object()}

    def user(value: Any, context: object) -> Any:
        yield Issue(("name",), "domain", parameters, "not allowed")
        yield Issue(("item", "tags", 0), "required", {}, "")

    module = make(good_user=user)
    text = b'{"userName": "", "item": {"tags": [], "data": 1}}'
    for parse, data in ((module.User.parse, USER), (module.User.parse_json, text)):
        with pytest.raises(ValidationError) as caught:
            parse(data)
        first, second = caught.value.issues
        assert first == Issue(("userName",), "domain", parameters, "not allowed")
        assert second == Issue(("item", "tags", 0), "required", {}, "")


def test_the_issues_of_a_hook_have_a_limit(make: Callable[..., Any]) -> None:
    module = make(good_user=lambda value, context: itertools.repeat(Issue((), "a", {}, "")))
    with pytest.raises(ValidationError) as caught:
        module.User.parse(USER)
    assert len(caught.value.issues) == 1_000


def test_a_hook_can_have_the_name_of_a_number(generate: Generate, monkeypatch: pytest.MonkeyPatch) -> None:
    seen: list[str] = []
    hooks = ModuleType("some_hooks")
    hooks.__dict__.update(a=lambda value, context: seen.append("a"), _0=lambda value, context: seen.append("_0"))
    monkeypatch.setitem(sys.modules, "some_hooks", hooks)
    module: Any = generate('type A {\n  x Int @hook("a") @hook("_0")\n}\n', hooks="some_hooks")
    module.A.parse({"x": 1})
    assert seen == ["a", "_0"]


def test_an_exception_of_a_hook_goes_out_as_it_is(make: Callable[..., Any]) -> None:
    error = LookupError("mine")

    def fail(value: object, context: object) -> None:
        raise error

    def later(value: object, context: object) -> Any:
        yield Issue((), "a", {}, "")
        raise error

    for module in (make(fail), make(later)):
        with pytest.raises(LookupError) as caught:
            module.User.parse(USER)
        assert caught.value is error
    # Also the one of a `parse` in the hook.
    module = make(good_user=lambda value, context: module.Plain.parse({"x": 0}))
    with pytest.raises(ValidationError, match="x"):
        module.User.parse(USER)


def test_a_hook_is_synchronous(make: Callable[..., Any]) -> None:
    async def tags(value: object, context: object) -> None:
        return None

    with warnings.catch_warnings():
        # A coroutine that nothing awaited would warn.
        warnings.simplefilter("error")
        with pytest.raises(TypeError, match="`noTags`.*synchronous"):
            make(tags).User.parse(USER)
        gc.collect()


@pytest.mark.parametrize(
    "result",
    [
        True,
        "text",
        b"text",
        {"path": ()},
        Issue((), "a", {}, ""),
        ["text"],
        [None],
        [Issue(("a", -1), "a", {}, "")],
        [Issue((True,), "a", {}, "")],
        [Issue((2**70,), "a", {}, "")],
        [Issue(("\ud800",), "a", {}, "")],
        [Issue(("name\udc00x",), "a", {}, "")],
        [Issue(("name", None, "x"), "a", {}, "")],  # type: ignore[arg-type]
        [Issue((), "a", [], "")],  # type: ignore[arg-type]
        [Issue((), "a", [1], "")],  # type: ignore[arg-type]
        [Issue((1.5,), "a", {}, "")],  # type: ignore[arg-type]
        [Issue("name", "a", {}, "")],  # type: ignore[arg-type]
        [Issue((), 1, {}, "")],  # type: ignore[arg-type]
        [Issue((), "a", None, "")],  # type: ignore[arg-type]
        [Issue((), "a", {}, None)],  # type: ignore[arg-type]
    ],
)
def test_a_wrong_result_is_a_type_error_with_the_name_of_the_hook(make: Callable[..., Any], result: object) -> None:
    with pytest.raises(TypeError, match="`goodUser`"):
        make(good_user=lambda value, context: result).User.parse(USER)


def test_the_module_of_the_hooks_is_imported_only_to_run_a_hook(generate: Generate, tmp_path: Path) -> None:
    module: Any = generate(SCHEMA, hooks="no_such_module")
    assert module.Plain.parse({"x": 1}).x == 1
    user = module.User.parse(USER, shape_only=True)
    assert module.User.dump(user) == USER
    assert module.User.parse_json(user.dump_json(), shape_only=True) == user
    _, gaps = module.User.json_schema()
    assert sum("goodUser" in str(gap) for gap in gaps) == 1
    with pytest.raises(ModuleNotFoundError, match="no_such_module"):
        module.User.parse(USER)


def test_a_missing_function_is_an_import_error(generate: Generate) -> None:
    module: Any = generate(SCHEMA, hooks="hook_functions")
    with pytest.raises(ImportError, match="no_tags"):
        module.User.parse(USER)


@pytest.mark.parametrize("first", ["types_module", "my_hooks"])
def test_the_module_of_the_hooks_can_import_the_generated_one(tmp_path: Path, first: str) -> None:
    write(tmp_path, SCHEMA, hooks="my_hooks")
    (tmp_path / "my_hooks.py").write_text(
        "from types_module import User\nimport vali\n"
        "def no_tags(value, context): pass\n"
        "def good_user(user, context):\n    return [vali.Issue(('name',), 'x', {}, '')] if isinstance(user, User) else None\n"
    )
    program = f"import {first}\nfrom types_module import User\nfrom vali import ValidationError\ntry:\n    User.parse({USER!r})\nexcept ValidationError as e:\n    print(e.issues[0].path)"
    ran = subprocess.run([sys.executable, "-c", program], cwd=tmp_path, capture_output=True, text=True)
    assert ran.stdout == "('userName',)\n", ran.stderr


def test_the_module_of_the_hooks_can_parse_in_its_import(generate: Generate, monkeypatch: pytest.MonkeyPatch) -> None:
    ran: list[str] = []

    class Loading(ModuleType):
        def __getattr__(self, name: str) -> Hook:
            if not ran:
                ran.append(name)
                assert module.User.parse(USER).name == "Ada"
            return nothing

    monkeypatch.setitem(sys.modules, "loading_hooks", Loading("loading_hooks"))
    module: Any = generate(SCHEMA, hooks="loading_hooks")
    assert module.User.parse(USER).name == "Ada"
    assert len(ran) == 1
