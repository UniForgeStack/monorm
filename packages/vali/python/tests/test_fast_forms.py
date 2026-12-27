"""The fast path for `now()`, unions, `Map`, `@@extra(allow)`, checks and hooks."""

from __future__ import annotations

import copy
import datetime as dt
import gc
import json
import signal
import sys
import threading
import tracemalloc
import uuid
from collections.abc import Callable, Iterator
from decimal import Decimal
from functools import partial
from typing import Any

import pytest
from conftest import Generate
from test_fast import interrupts, needs_fast, needs_timer, result, same
from vali import Issue, ValidationError
from vali._native import fast

pytestmark = needs_fast

SCHEMA = """
type Size = "small" | "large"
type Inner {
  at DateTime @default(now())
}
type Times {
  first DateTime @default(now())
  other DateTime? @default(now())
  day Date @default(now())
  inner Inner[]
}
type Leaf {
  kind "leaf"
  n Int @default(1)
  @@check(n != 13, "bad luck")
}
type Fork {
  kind "fork"
  left Tree? @optional
  right Tree? @optional
}
type Tree = Fork | Leaf
type Bag {
  trees Map<Tree> @default({})
  size Size @default("small")
  @@extra(allow)
  @@check(size == "small" | trees != null)
}
type Raw {
  data Json
}
type Rows {
  rows Map<Float[]>
}
type Hooked {
  name String @alias("the name") @hook("see")
  tags String[] @default([]) @hook("see")
  note String? @optional @hook("see")
  bags Bag[] @default([])
  @@extra(allow)
  @@hook("see")
}
type Many {
  items Hooked[]
}
type Ids {
  ids Uuid[] @hook("see")
  name String @alias("the name") @hook("see")
}
type Owner {
  ids Uuid[]
  @@hook("see")
  @@hook("see")
}
type Prices {
  map Map<Decimal>
}
type Checked {
  items Decimal[]
  @@extra(allow)
  @@check(items != null)
}
"""
See = Callable[[Any, Any], Any]


class Seen:
    """The module of the hooks. A test sets `run`."""

    run: See = staticmethod(lambda value, context: None)

    def __init__(self) -> None:
        self.values: list[Any] = []

    def see(self, value: Any, context: Any) -> Any:
        self.values.append(value)
        return self.run(value, context)


@pytest.fixture(scope="module")
def forms(generate: Generate) -> Iterator[Any]:
    seen = Seen()
    sys.modules["form_hooks"] = seen  # type: ignore[assignment]
    module: Any = generate(SCHEMA, hooks="form_hooks")
    module.seen = seen
    yield module
    del sys.modules["form_hooks"]


@pytest.fixture
def seen(forms: Any) -> Seen:
    forms.seen.values.clear()
    forms.seen.run = lambda value, context: None
    made: Seen = forms.seen
    return made


@pytest.mark.parametrize("on", [True, False])
def test_one_call_has_one_now(forms: Any, on: bool) -> None:
    hits = fast(on)[0]
    before = dt.datetime.now(dt.timezone.utc)
    value = forms.Times.parse_json('{"inner": [{}, {}]}')
    after = dt.datetime.now(dt.timezone.utc)
    assert fast(True)[0] - hits == on
    assert value.first == value.other == value.inner[1].at
    assert before <= value.first <= after and value.first.tzinfo is dt.timezone.utc
    assert type(value.day) is dt.date and value.day == value.first.date()


@pytest.mark.parametrize("name", ["parse", "parse_json"])
@pytest.mark.parametrize("on", [True, False])
def test_a_hook_that_raises_runs_one_time(forms: Any, seen: Seen, name: str, on: bool) -> None:
    def run(value: object, context: object) -> None:
        raise ValidationError([Issue((), "own", {}, "mine")]) if context == "issue" else KeyError("mine")

    seen.run = run
    data: Any = {"the name": "a"}
    given = json.dumps(data) if name == "parse_json" else data
    fast(on)
    for context, kind in ((None, KeyError), ("issue", ValidationError)):
        seen.values.clear()
        with pytest.raises(kind):
            getattr(forms.Hooked, name)(given, context=context)
        assert seen.values == ["a"]


def test_no_hook_runs_before_the_full_read_has_passed(forms: Any, seen: Seen) -> None:
    """The full check runs the hooks of the correct parts, so a call of the fast path makes one too many."""
    name = {"the name": "a"}
    for wrong in ({**name, "tags": [1]}, {**name, "bags": [{"trees": {"t": {"kind": "leaf", "n": 13}}}]}, {**name, "x": object()}, {"items": [name, {}]}):
        seen.values.clear()
        run = partial((forms.Many if "items" in wrong else forms.Hooked).parse, wrong)
        same(run, direct=False)
        count = len(seen.values)
        fast(False)
        result(run)
        fast(True)
        assert len(seen.values) * 2 == count * 3, wrong


def test_a_hook_does_not_run_for_a_default(forms: Any, seen: Seen) -> None:
    for data, count in (({"the name": "a"}, 2), ({"the name": "a", "tags": [], "note": None}, 3), ({"the name": "a", "note": "b"}, 3)):
        seen.values.clear()
        same(partial(forms.Hooked.parse, data), direct=True)
        assert len(seen.values) == 2 * count


def test_a_hook_that_parses(forms: Any, seen: Seen) -> None:
    def run(value: Any, context: int) -> None:
        if context:
            assert repr(forms.Hooked.parse({"the name": "b", "x": [context]}, context=context - 1).extra) == f"{{'x': [{context}]}}"

    seen.run = run
    same(lambda: forms.Hooked.parse({"the name": "a", "tags": ["c"]}, context=3))
    assert len(seen.values) == 2 * (3 + 3 * (2 + 2 * (2 + 2 * 2)))


@pytest.mark.parametrize("name", ["parse", "parse_json"])
def test_a_hook_that_changes_its_value(forms: Any, seen: Seen, name: str) -> None:
    def run(value: Any, context: object) -> None:
        if isinstance(value, list):
            value.append("more")
        elif not isinstance(value, str):
            value.extra["y"] = 1
            value.extra["x"].append(2)
            value.tags.clear()

    seen.run = run
    data: Any = {"the name": "a", "tags": ["c"], "x": [1]}
    same(lambda: getattr(forms.Hooked, name)(json.dumps(data) if name == "parse_json" else data))
    assert data == {"the name": "a", "tags": ["c"], "x": [1]}


@pytest.mark.parametrize("name", ["parse", "parse_json"])
def test_the_order_and_the_paths_of_the_hooks(forms: Any, seen: Seen, name: str) -> None:
    seen.run = lambda value, context: [Issue(("in",), "own", {}, repr(value))]
    data: Any = {"items": [{"the name": "a", "tags": ["c"], "note": "n"}, {"the name": "b", "x": 1}]}
    found: Any = same(lambda: getattr(forms.Many, name)(json.dumps(data) if name == "parse_json" else data))
    # A hook of an object does not run after an issue in it.
    assert len(found) == 4


def test_a_default_with_a_check_takes_the_fast_path(forms: Any) -> None:
    same(lambda: forms.Bag.parse({}), direct=True)
    same(lambda: forms.Bag.parse_json("{}"), direct=True)


@pytest.mark.parametrize("number", [2**63, -(2**63) - 1, 10**400, 10**4000, 10**5000], ids=["over", "under", "400", "4000", "5000"])
def test_a_long_whole_number(forms: Any, number: int) -> None:
    # Python writes no more than 4300 digits.
    is_direct = number < 10**4300
    for data in (number, [number], {"a": number}):
        same(partial(forms.Raw.parse, {"data": data}), direct=is_direct)
        same(forms.Raw(data=data).dump, direct=is_direct)
        same(forms.Raw(data=data).dump_json, direct=is_direct)
        same(partial(forms.Bag.parse, {"more": data}), direct=is_direct)
        same(forms.Bag(extra={"more": data}).dump_json, direct=is_direct)


@pytest.mark.parametrize("is_last", [True, False])
def test_deep_unions(forms: Any, is_last: bool) -> None:
    """The time must not double with each level when the discriminator comes last."""

    def nested(levels: int) -> dict[str, Any]:
        out: dict[str, Any] = {"kind": "leaf"}
        for _ in range(levels):
            out = {"right": {"kind": "leaf"}, "left": out, "kind": "fork"} if is_last else {"kind": "fork", "left": out}
        return out

    for levels, direct in ((60, True), (126, None), (127, None), (128, None), (129, None), (200, None)):
        data = nested(levels)
        value: Any = same(partial(forms.TreeType.parse, data), direct=direct)
        assert same(partial(forms.TreeType.parse_json, json.dumps(data)), direct=direct) == value
        if direct:
            made = forms.TreeType.parse(data)
            same(partial(forms.TreeType.dump, made), direct=True)
            same(partial(forms.TreeType.dump_json, made), direct=True)


RAW = [
    '{"kind": "leaf", "kind": "leaf"}',
    '{"kind": "leaf", "kind": "fork"}',
    '{"kind": "fork", "n": 1, "kind": "leaf"}',
    '{"left": {"kind": "leaf"}, "left": {"kind": "leaf"}, "kind": "fork"}',
    '{"left": {"kind": "leaf", "n": 13}, "kind": "fork"}',
    '{"k\\u0069nd": "leaf"}',
    '{"kind": "\\u006ceaf"}',
    '{"kind": "leaf\\u0000"}',
    '{"kind": null}',
    '{"kind": ["leaf"]}',
    '{"n": 1}',
    '{"n": 1, "kind"',
    '{"n": 1, "kind": "leaf"',
    '{"n": 1, "kind": "leaf"} x',
    '{"n": tru, "kind": "leaf"}',
    '{"n": "\ud800", "kind": "leaf"}',
    '{"n": 1,, "kind": "leaf"}',
    '{"x": 1e400, "kind": "leaf"}',
    "{}",
    "[]",
    "null",
    "",
]


@pytest.mark.parametrize("raw", RAW)
def test_the_text_of_a_union(forms: Any, raw: str) -> None:
    same(lambda: forms.TreeType.parse_json(raw))
    same(lambda: forms.TreeType.parse_json(raw.encode("utf-8", "surrogatepass")))
    same(lambda: forms.Bag.parse_json(f'{{"trees": {{"a": {raw}}}}}'))
    try:
        data = json.loads(raw)
    except ValueError:
        return
    same(lambda: forms.TreeType.parse(data))


@pytest.mark.parametrize(
    "raw",
    [
        '{"x": 1, "x": 1}',
        '{"x": 1, "\\u0078": 2}',
        '{"": 1, "": 2}',
        '{"trees": {"a": {"kind": "leaf"}, "a": {"kind": "leaf"}}}',
        '{"trees": {"a": {"kind": "leaf"}, "\\u0061": {"kind": "leaf"}}}',
        '{"trees": {}, "trees": {}}',
        '{"trees": {"\\ud800": {"kind": "leaf"}}}',
        '{"\\ud800": 1}',
        '{"\\u0000": 1, "a\\u0000": 2, "a": 3}',
        '{"x": -0, "y": -0.0, "z": 1e-400, "a": 100000000000000000000, "b": 1E5}',
        '{"x": 1e400}',
        '{"x": {"a": 1, "a": 2}}',
        '{"extra": {"a": 1}}',
        '{"size": "large", "trees": {}}',
        '{"trees": null}',
    ],
)
def test_the_keys_of_a_map_and_the_extra_keys(forms: Any, raw: str) -> None:
    same(lambda: forms.Bag.parse_json(raw))
    data = json.loads(raw)
    same(lambda: forms.Bag.parse(data))
    try:
        value = forms.Bag.parse(data)
    except ValidationError:
        return
    same(value.dump)
    same(value.dump_json)


def test_keys_that_are_not_text(forms: Any) -> None:
    class Key(str):
        def __hash__(self) -> int:
            return 1

        def __eq__(self, other: object) -> bool:
            return True

    for key in (1, None, Key("a"), b"a", ("a",)):
        same(partial(forms.Bag.parse, {key: 1}))
        same(partial(forms.Bag.parse, {"trees": {key: {"kind": "leaf"}}}))
        same(forms.Bag(extra={key: 1}).dump)
        same(forms.Bag(extra={key: 1}).dump_json)
        same(forms.Bag(trees={key: forms.Leaf()}).dump_json)


def test_a_field_that_is_also_an_extra_key(forms: Any) -> None:
    for key in ("trees", "size", "extra", "the name", "name"):
        for value in (forms.Bag(extra={key: 1}), forms.Hooked(name="a", extra={key: 1})):
            same(value.dump)
            same(value.dump_json)
            same(partial(type(value).parse, value))
    same(lambda: forms.Hooked.parse({"the name": "a", "name": "b"}), direct=False)


def test_the_value_of_a_check_that_a_user_changed(forms: Any) -> None:
    leaf = forms.Leaf(n=13)
    for run in (leaf.dump, leaf.dump_json, partial(forms.Leaf.parse, leaf), partial(forms.TreeType.parse, leaf)):
        same(run)
    del leaf.n
    for run in (leaf.dump, leaf.dump_json, partial(forms.Leaf.parse, leaf), partial(forms.TreeType.parse, leaf)):
        same(run)


def test_an_instance_of_a_member_or_of_a_subclass(forms: Any) -> None:
    class Own(forms.Leaf):  # type: ignore[misc]
        pass

    class Lies:
        kind = "leaf"
        n = 1
        __class__ = forms.Leaf

    lies: Any = Lies()
    for value in (forms.Leaf(), forms.Fork(left=Own()), Own(), lies, forms.Bag()):
        same(partial(forms.TreeType.parse, value))
        same(partial(forms.TreeType.dump, value))
        same(partial(forms.TreeType.dump_json, value))
        same(partial(forms.Bag.parse, {"trees": {"a": value}}))
        same(forms.Bag(trees={"a": value}).dump_json)


def test_a_cycle_and_many_references(forms: Any) -> None:
    fork = forms.Fork()
    fork.left = fork
    extra: dict[str, Any] = {}
    extra["me"] = extra
    for run in (partial(forms.TreeType.parse, fork), fork.dump, fork.dump_json, forms.Bag(extra=extra).dump, partial(forms.Bag.parse, extra)):
        same(run, direct=False)
    # Each list alone has too many values together with the object around it.
    row = [0.0] * 10_000_000
    for run in (partial(forms.Rows.parse, {"rows": {"a": row}}), forms.Rows(rows={"a": row}).dump, partial(forms.Bag.parse, {"x": row}), forms.Bag(extra={"x": row}).dump_json):
        assert "size" in str(same(run, direct=False))


@pytest.mark.parametrize("name", ["trees", "extra", "hooked"])
def test_no_shared_parts(forms: Any, seen: Seen, name: str) -> None:
    """The result has no list or dict of the input."""
    data: dict[str, Any] = {"trees": {"a": {"kind": "leaf", "n": 1}}, "x": [{"b": []}]}
    given = copy.deepcopy(data)
    value = forms.Hooked.parse({"the name": "a", "bags": [data]}).bags[0] if name == "hooked" else forms.Bag.parse(data)
    out = value.dump()
    value.trees["b"] = 1
    value.extra["x"][0]["b"].append(1)
    assert data == given == {key: item for key, item in out.items() if key != "size"}
    assert forms.Bag.parse({}).trees is not forms.Bag.parse({}).trees


def test_a_collection_in_a_hook_and_no_lost_reference(forms: Any, seen: Seen) -> None:
    data = {"items": [{"the name": "a b", "tags": ["c"], "bags": [{"trees": {"t": {"kind": "fork", "left": {"kind": "leaf"}}}, "z": [1.5]}], "x": {"y": [10**30]}}] * 5}
    raw, bad = json.dumps(data), json.dumps({"items": [*data["items"], {}]})
    seen.run = lambda value, context: context and gc.collect() and None

    def turn() -> None:
        for _ in range(20):
            forms.Many.parse(data).dump()
            forms.Many.parse_json(raw).dump_json()
            forms.Times.parse({"inner": [{}]})
            result(lambda: forms.Many.parse_json(bad))
            result(lambda: forms.Many.parse({"items": [*data["items"], 1]}))
            result(lambda: forms.TreeType.parse({"kind": "leaf", "n": 13}))
        seen.values.clear()
        gc.collect()

    same(lambda: forms.Many.parse(data, context=True), direct=True)
    turn()
    watched = [data["items"][0], data["items"][0]["tags"], data["items"][0]["bags"], forms.Many, forms.Leaf, forms.Bag]
    before, blocks = [sys.getrefcount(item) for item in watched], sys.getallocatedblocks()
    turn()
    assert [sys.getrefcount(item) for item in watched] == before
    assert abs(sys.getallocatedblocks() - blocks) < 200


def test_a_hook_lets_other_threads_in(forms: Any, seen: Seen) -> None:
    started, done = threading.Event(), threading.Event()

    def run(value: object, context: object) -> None:
        if context == "wait":
            started.set()
            assert done.wait(20)

    seen.run = run
    found: list[Any] = []
    waits = threading.Thread(target=lambda: found.append(forms.Hooked.parse({"the name": "a", "x": 1}, context="wait")))
    waits.start()
    assert started.wait(20)
    for _ in range(200):
        assert forms.Hooked.parse_json('{"the name": "b"}').name == "b"
    done.set()
    waits.join()
    assert repr(found[0]) == repr(forms.Hooked.parse({"the name": "a", "x": 1}))


@needs_timer
@pytest.mark.parametrize("on", [True, False])
@pytest.mark.parametrize("name", ["parse", "dump", "dump_json"])
@pytest.mark.parametrize("form", ["map", "check", "extra", "hooks"])
def test_the_exception_of_a_signal_handler(forms: Any, seen: Seen, form: str, name: str, on: bool) -> None:
    def call(count: int) -> object:
        if form == "map":
            value = forms.Prices(map={str(i): Decimal("1.5") for i in range(count)})
        elif form == "check":
            value = forms.Checked(items=[Decimal("1.5")] * count)
        elif form == "extra":
            value = forms.Checked(items=[], extra={"a": [10**100] * count})
        else:
            count //= 20
            value = forms.Many(items=[forms.Hooked(name="a", tags=["b"], extra={"a": 10**100})] * count)
        if name != "parse":
            return getattr(value, name)
        return partial(type(value).parse, value.dump())

    fast(on)
    interrupts(call, 20_000)


@pytest.mark.parametrize("name", ["Ids", "Owner"])
def test_a_signal_while_the_value_of_a_hook_is_read(forms: Any, seen: Seen, monkeypatch: pytest.MonkeyPatch, name: str) -> None:
    """An issue with a path reads the value again. A UUID runs code of Python there, so a signal handler can run."""
    text = uuid.UUID.__str__
    armed = False

    def interrupted(value: uuid.UUID) -> str:
        nonlocal armed
        if armed:
            armed = False
            signal.raise_signal(signal.SIGINT)
        return text(value)

    def stop(*_: object) -> None:
        raise TimeoutError("stop")

    def run(value: object, context: object) -> list[Issue]:
        nonlocal armed
        armed = True
        return [Issue(("ids", 0) if name == "Owner" else (0,), "own", {}, "mine")]

    seen.run = run
    monkeypatch.setattr(uuid.UUID, "__str__", interrupted)
    before = signal.signal(signal.SIGINT, stop)
    try:
        with pytest.raises(TimeoutError, match="stop"):
            getattr(forms, name).parse({"ids": [uuid.UUID(int=i) for i in range(3)], "the name": "a"})
    finally:
        armed = False
        signal.signal(signal.SIGINT, before)
    assert len(seen.values) == 1


def test_a_long_dump(forms: Any) -> None:
    """More than one part of 65,536 bytes goes to the result."""
    whole = [["é" * 9, i, {"k": i / 4}] for i in range(30_000)]
    values = [
        forms.Raw.parse({"data": whole}),
        forms.Raw.parse({"data": {f"key {i}": item for i, item in enumerate(whole)}}),
        forms.Raw.parse({"data": ["a" * 300_000, "b", "c" * 70_000]}),
        forms.Rows.parse({"rows": {f"row {i}": [i / 8] * (i % 7) for i in range(9_000)}}),
        forms.Times.parse({"inner": [{"at": "2026-01-02T03:04:05Z"}] * 9_000}),
    ]
    for value in values:
        same(value.dump_json, direct=True)
        assert json.loads(value.dump_json()) == json.loads(json.dumps(value.dump(), default=lambda at: at.isoformat().replace("+00:00", "Z")))
    for count in range(65_520, 65_545):
        same(forms.Raw.parse({"data": ["a" * count, "b"]}).dump_json, direct=True)
    broken = values[0]
    broken.data.append(object())
    same(broken.dump_json, direct=False)


def test_a_long_dump_keeps_no_memory(forms: Any) -> None:
    value = forms.Raw.parse({"data": ["a" * 1_000] * 5_000})
    tracemalloc.start()
    try:
        value.dump_json()
        before = tracemalloc.get_traced_memory()[0]
        for _ in range(20):
            value.dump_json()
        value.data.append(object())
        for _ in range(20):
            result(value.dump_json)
        assert tracemalloc.get_traced_memory()[0] - before < 1_000_000
    finally:
        tracemalloc.stop()
