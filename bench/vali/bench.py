"""Time vali against Pydantic and msgspec on the types of types.vali.prisma; `run.sh` builds and starts it.

    python bench.py [--seconds 60] [--case users] [--out FILE.json]

All libraries run one after the other in each round, and the minimum of the rounds counts.
Before a measurement the results of the libraries are compared, and a difference stops the run.
"""

import argparse
import datetime
import decimal
import gc
import json
import os
import platform
import sys
import time
import uuid
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Annotated, Any, Literal, NamedTuple, Self

import msgspec
import pydantic
from pydantic import AfterValidator, BaseModel, ConfigDict, Field, TypeAdapter, model_validator

sys.path.insert(0, str(Path(__file__).parent / "build"))
import vali
import vali_types
from vali import _native

OPERATIONS = ("parse_json", "parse", "dump_json", "dump")
LIBRARIES = ("vali", "pydantic", "msgspec")
COUNT = 1000
THREADS = 8
ROUND = 0.001  # seconds of one library in one round, long against the clock and short against the noise
NATIVE = (uuid.UUID, datetime.datetime, datetime.date, decimal.Decimal)


class Strict(BaseModel):
    model_config = ConfigDict(strict=True)


class PAddress(Strict):
    street: Annotated[str, Field(min_length=1, max_length=100)]
    city: str
    zip: Annotated[str, Field(pattern="^[0-9]{5}$")]


class PUser(Strict):
    id: Annotated[int, Field(ge=1)]
    name: Annotated[str, Field(min_length=1, max_length=50)]
    email: Annotated[str, Field(pattern="^[^@]+@[^@]+$")]
    score: float
    active: bool
    note: str | None
    tags: list[str]
    address: PAddress


class PEvent(Strict):
    id: uuid.UUID
    at: datetime.datetime
    day: datetime.date
    price: decimal.Decimal


class PCat(Strict):
    kind: Literal["cat"]
    lives: Annotated[int, Field(ge=0, le=9)]


class PDog(Strict):
    kind: Literal["dog"]
    name: Annotated[str, Field(min_length=1, max_length=40)]


class POwner(Strict):
    name: str
    pet: Annotated[PCat | PDog, Field(discriminator="kind")]


class PSettings(Strict):
    name: str
    theme: str = "light"
    size: int = 10
    ratio: float = 1.5
    beta: bool = False


class PArticle(Strict):
    title: str
    body: str


class PSpan(Strict):
    start: int
    end: int

    @model_validator(mode="after")
    def in_order(self) -> Self:
        if self.start >= self.end:
            raise ValueError("start < end")
        return self


def now() -> datetime.datetime:
    return datetime.datetime.now(datetime.timezone.utc)


def other_than(text: str) -> Callable[[str], str]:
    def check(value: str) -> str:
        if value == text:
            raise ValueError(f"not {text}")
        return value

    return check


class PNote(Strict):
    text: str
    at: datetime.datetime = Field(default_factory=now)


class PScore(Strict):
    name: str
    points: dict[str, int]


class PLabel(Strict):
    model_config = ConfigDict(strict=True, extra="allow")
    id: int


class PAccount(Strict):
    name: Annotated[str, AfterValidator(other_than("admin"))]
    code: Annotated[str, AfterValidator(other_than("none"))]


class MAddress(msgspec.Struct):
    street: Annotated[str, msgspec.Meta(min_length=1, max_length=100)]
    city: str
    zip: Annotated[str, msgspec.Meta(pattern="^[0-9]{5}$")]


class MUser(msgspec.Struct):
    id: Annotated[int, msgspec.Meta(ge=1)]
    name: Annotated[str, msgspec.Meta(min_length=1, max_length=50)]
    email: Annotated[str, msgspec.Meta(pattern="^[^@]+@[^@]+$")]
    score: float
    active: bool
    note: str | None
    tags: list[str]
    address: MAddress


class MEvent(msgspec.Struct):
    id: uuid.UUID
    at: datetime.datetime
    day: datetime.date
    price: decimal.Decimal


class MCat(msgspec.Struct, tag_field="kind", tag="cat"):
    lives: Annotated[int, msgspec.Meta(ge=0, le=9)]


class MDog(msgspec.Struct, tag_field="kind", tag="dog"):
    name: Annotated[str, msgspec.Meta(min_length=1, max_length=40)]


class MOwner(msgspec.Struct):
    name: str
    pet: MCat | MDog


class MSettings(msgspec.Struct):
    name: str
    theme: str = "light"
    size: int = 10
    ratio: float = 1.5
    beta: bool = False


class MArticle(msgspec.Struct):
    title: str
    body: str


class MSpan(msgspec.Struct):
    start: int
    end: int

    def __post_init__(self) -> None:
        if self.start >= self.end:
            raise ValueError("start < end")


class MNote(msgspec.Struct):
    text: str
    at: datetime.datetime = msgspec.field(default_factory=now)


class PPeriod(Strict):
    start: int
    end: int

    @model_validator(mode="after")
    def ordered(self) -> Self:
        if self.start >= self.end:
            raise ValueError("start < end")
        return self


def few(tags: list[str]) -> list[str]:
    if len(tags) > 9:
        raise ValueError("too many tags")
    return tags


class PBasket(Strict):
    name: str
    tags: Annotated[list[str], AfterValidator(few)]


class MScore(msgspec.Struct):
    name: str
    points: dict[str, int]


class MAccount(msgspec.Struct):
    name: str
    code: str

    def __post_init__(self) -> None:
        if self.name == "admin" or self.code == "none":
            raise ValueError("a reserved name")


class MPeriod(msgspec.Struct):
    start: int
    end: int

    def __post_init__(self) -> None:
        if self.start >= self.end:
            raise ValueError("start < end")


class MBasket(msgspec.Struct):
    name: str
    tags: list[str]

    def __post_init__(self) -> None:
        if len(self.tags) > 9:
            raise ValueError("too many tags")


class Case(NamedTuple):
    name: str
    item: str
    items: str
    row: Callable[[int], dict[str, Any]]
    moving: str = ""  # a key with another value in each call


def user(i: int) -> dict[str, Any]:
    address = {"street": f"{i} Main Street", "city": "Springfield", "zip": "12345"}
    note = None if i % 3 else "a note"
    return {"id": i + 1, "name": f"User {i}", "email": f"user{i}@example.com", "score": i * 1.37 + 0.5, "active": i % 2 == 0, "note": note, "tags": ["alpha", "beta", "gamma"], "address": address}


def event(i: int) -> dict[str, Any]:
    at = datetime.datetime(2026, 1, 2, 3, 4, 5, 678900, tzinfo=datetime.timezone.utc) + datetime.timedelta(minutes=i)
    return {"id": uuid.UUID(int=i * 0x1234567890ABCDEF1234567), "at": at, "day": at.date(), "price": decimal.Decimal(1000 + i) / 100}


def owner(i: int) -> dict[str, Any]:
    return {"name": f"Owner {i}", "pet": {"kind": "dog", "name": f"Dog {i}"} if i % 2 else {"kind": "cat", "lives": i % 10}}


def article(i: int) -> dict[str, Any]:
    return {"title": f"Article {i}", "body": f"A sentence of article {i}, with a \"quote\" and a caf\u00e9.\n" * 40}


CASES = (
    Case("users", "User", "Users", user),
    Case("dates", "Event", "Events", event),
    Case("union", "Owner", "Owners", owner),
    Case("defaults", "Settings", "SettingsList", lambda i: {"name": f"Settings {i}"}),
    Case("unknown key", "User", "Users", lambda i: user(i) | {"extra": {"a": [1, 2, 3], "b": "text"}}),
    Case("long texts", "Article", "Articles", article),
    Case("type check", "Span", "Spans", lambda i: {"start": i, "end": i + 1}),
    Case("now", "Note", "Notes", lambda i: {"text": f"Note {i}"}, moving="at"),
    Case("map", "Score", "Scores", lambda i: {"name": f"Score {i}", "points": {f"round {n}": i + n for n in range(5)}}),
    Case("extra keys", "Label", "Labels", lambda i: {"id": i, "color": "red", "sizes": [1, 2, 3], "note": None}),
    Case("hook", "Account", "Accounts", lambda i: {"name": f"Account {i}", "code": f"A{i}"}),
    Case("type hook", "Period", "Periods", lambda i: {"start": i, "end": i + 1}),
    Case("list hook", "Basket", "Baskets", lambda i: {"name": f"Basket {i}", "tags": ["red", "green", f"tag {i}"]}),
)


class Subject(NamedTuple):
    """One operation of one library, and how to see its result as plain data."""

    call: Callable[[], Any]
    plain: Callable[[Any], Any]


def subjects(item: str, name: str, data: Any, raw: bytes) -> dict[str, dict[str, Subject]]:
    many = name != item
    v = getattr(vali_types, f"{name}Type" if many else name)
    p_item, m_item = globals()[f"P{item}"], globals().get(f"M{item}", dict[str, Any])
    p: TypeAdapter[Any] = TypeAdapter(list[p_item] if many else p_item)
    m = list[m_item] if many else m_item
    decoder, encoder = msgspec.json.Decoder(m), msgspec.json.Encoder()
    v_made, p_made, m_made = v.parse_json(raw), p.validate_json(raw), decoder.decode(raw)
    v_dump = (lambda made: v.dump(made)) if many else (lambda made: made.dump())
    m_dump = lambda made: msgspec.to_builtins(made, builtin_types=NATIVE)
    if many:
        p_calls = (lambda: p.validate_json(raw), lambda: p.validate_python(data), lambda: p.dump_json(p_made), lambda: p.dump_python(p_made))
        v_calls = (lambda: v.parse_json(raw), lambda: v.parse(data), lambda: v.dump_json(v_made), lambda: v.dump(v_made))
    else:
        p_calls = (lambda: p_item.model_validate_json(raw), lambda: p_item.model_validate(data), lambda: p_made.model_dump_json(), lambda: p_made.model_dump())
        v_calls = (lambda: v.parse_json(raw), lambda: v.parse(data), lambda: v_made.dump_json(), lambda: v_made.dump())
    m_calls = (lambda: decoder.decode(raw), lambda: msgspec.convert(data, m, builtin_types=NATIVE), lambda: encoder.encode(m_made), lambda: m_dump(m_made))
    same = lambda made: made
    # A list has no `dump` of its own in the generated module.
    plain = {"vali": (v_dump, v_dump, json.loads, same), "pydantic": (p.dump_python, p.dump_python, json.loads, same), "msgspec": (m_dump, m_dump, json.loads, same)}
    calls = {"vali": v_calls, "pydantic": p_calls, "msgspec": m_calls}
    # msgspec cannot keep an unknown key.
    libraries = LIBRARIES if f"M{item}" in globals() else LIBRARIES[:2]
    return {op: {library: Subject(calls[library][i], plain[library][i]) for library in libraries} for i, op in enumerate(OPERATIONS)}


def compare(where: str, found: dict[str, Any]) -> None:
    for library in found:
        if found[library] != found["vali"]:
            raise SystemExit(f"{where}: the result of {library} differs\n{str(found['vali'])[:300]}\n{str(found[library])[:300]}")


def without(key: str, made: Any) -> Any:
    rows = made if isinstance(made, list) else [made]
    return [{name: value for name, value in row.items() if name != key} for row in rows] if key else made


def is_fast(call: Callable[[], Any]) -> bool:
    """If vali takes the fast path for each step of this call."""
    hits, falls = _native.fast()
    call()
    after = _native.fast()
    return after[0] > hits and after[1] == falls


def measure(calls: dict[str, Callable[[], Any]], seconds: float) -> dict[str, float]:
    """The best time of one call in microseconds, for each library."""
    counts = {}
    for library, call in calls.items():
        start, n = time.perf_counter(), 0
        while time.perf_counter() - start < ROUND:
            call()
            n += 1
        counts[library] = max(1, n)
    best = dict.fromkeys(calls, float("inf"))
    end, rounds = time.perf_counter() + seconds, 0
    gc.collect()
    gc.disable()
    while time.perf_counter() < end or rounds < 5:
        rounds += 1
        for library, call in calls.items():
            n = counts[library]
            start = time.perf_counter()
            for _ in range(n):
                call()
            best[library] = min(best[library], (time.perf_counter() - start) / n * 1e6)
    gc.enable()
    return best


def fails(call: Callable[[], Any], error: type[Exception]) -> Callable[[], str]:
    def run() -> str:
        try:
            call()
        except error:
            return "refused"
        return "accepted"

    return run


def threaded(call: Callable[[], Any], pool: ThreadPoolExecutor) -> Callable[[], None]:
    def run() -> None:
        for done in [pool.submit(call) for _ in range(THREADS)]:
            done.result()

    return run


def plan(only: str | None) -> list[tuple[str, str, str, dict[str, Callable[[], Any]], bool]]:
    """Each measurement: case, size, operation, calls, and if vali takes the fast path. The results are compared here."""
    found = []
    pool = ThreadPoolExecutor(THREADS)
    for case in CASES:
        for size, name, data in (("1", case.item, case.row(7)), (f"{COUNT:,}", case.items, [case.row(i) for i in range(COUNT)])):
            raw = json.dumps(data, default=lambda value: value.isoformat() if isinstance(value, datetime.date) else str(value)).encode()
            for op, by_library in subjects(case.item, name, data, raw).items():
                calls = {library: subject.call for library, subject in by_library.items()}
                compare(f"{case.name}, {size}, {op}", {library: without(case.moving, subject.plain(subject.call())) for library, subject in by_library.items()})
                found.append((case.name, size, op, calls, is_fast(calls["vali"])))
                if case.name == "users" and size != "1":
                    found.append((f"{THREADS} threads", size, op, {library: threaded(call, pool) for library, call in calls.items()}, is_fast(calls["vali"])))
    errors = {"vali": vali.ValidationError, "pydantic": pydantic.ValidationError, "msgspec": msgspec.ValidationError}
    for size, count in (("1", 1), (f"{COUNT:,}", COUNT)):
        data = [*(user(i) for i in range(count - 1)), user(count - 1) | {"id": 0}]
        raw = json.dumps(data).encode()
        adapter, decoder = TypeAdapter(list[PUser]), msgspec.json.Decoder(list[MUser])
        by_op: dict[str, dict[str, Callable[[], Any]]] = {
            "parse_json": {"vali": lambda raw=raw: vali_types.UsersType.parse_json(raw), "pydantic": lambda raw=raw: adapter.validate_json(raw), "msgspec": lambda raw=raw: decoder.decode(raw)},
            "parse": {"vali": lambda data=data: vali_types.UsersType.parse(data), "pydantic": lambda data=data: adapter.validate_python(data), "msgspec": lambda data=data: msgspec.convert(data, list[MUser])},
        }
        for op, calls in by_op.items():
            guarded = {library: fails(call, errors[library]) for library, call in calls.items()}
            results = {library: call() for library, call in guarded.items()}
            assert results["vali"] == "refused"
            compare(f"one issue, {size}, {op}", results)
            found.append(("one issue", size, op, guarded, False))
    return [entry for entry in found if only is None or entry[0] == only]


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--seconds", type=float, default=60)
    parser.add_argument("--case")
    parser.add_argument("--out", type=Path)
    options = parser.parse_args()
    entries = plan(options.case)
    rows = []
    print("| Case | Items | Operation | vali µs | Pydantic µs | msgspec µs | vali / Pydantic | vali / msgspec | Fast path |")
    print("|---|---:|---|---:|---:|---:|---:|---:|---|")
    for case, size, op, calls, fast in entries:
        best = measure(calls, options.seconds / len(entries))
        rows.append({"case": case, "items": size, "operation": op, "fast": fast, "microseconds": best})
        ours = best["vali"]
        theirs = [best.get(library) for library in LIBRARIES[1:]]
        cells = [*(f"{time:.2f}" if time else "" for time in theirs), *(f"{ours / time:.2f}" if time else "" for time in theirs)]
        print(f"| {case} | {size} | `{op}` | {ours:.2f} | {' | '.join(cells)} | {'yes' if fast else 'no'} |", flush=True)
    if options.out:
        versions = {"python": platform.python_version(), "pydantic": pydantic.VERSION, "msgspec": msgspec.__version__}
        options.out.write_text(json.dumps({"versions": versions, "machine": platform.platform(), "load": os.getloadavg(), "rows": rows}, indent=1) + "\n")


if __name__ == "__main__":
    main()
