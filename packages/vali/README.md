# vali

`vali` checks data against the types of one schema file, and gives typed Python objects.
It needs Python 3.11 or newer and no other package.
It is not published yet.

## The schema

`shop.vali.prisma`:

```prisma
type PetKind = "cat" | "dog"

type Pet = Cat | Dog

type Cat {
  kind  "cat"
  lives Int @range(0, 9) @default(9)
}

type Dog {
  kind "dog"
  name String @length(1, 40)
}

type User {
  name  String  @length(min: 1)
  email String  @pattern("@")
  note  String? @optional
  pets  Pet[]   @default([])
}
```

## The settings

`vali.toml`:

```toml
schema = "shop.vali.prisma"
mode = "strict"

[python]
output = "app/shop_types.py"
```

The settings can also be in `[tool.vali]` of `pyproject.toml` or in `"vali"` of `package.json`, but in one of the three only.
Each path starts at the folder of the settings file.
`mode` is `strict` (the default) or `lax`.
[Lax mode](../../crates/vali/src/lib.rs) reads more forms of a scalar, such as `"5"` for an `Int`: the table is in the documentation of the crate.

## Generate

```bash
python -m vali generate                  # write the module
python -m vali generate --check          # write nothing; exit code 1 when the module is old
python -m vali json-schema User          # print the JSON Schema of the input
python -m vali json-schema User --output-mode   # print the JSON Schema of what `dump_json` gives
```

Each command reads `vali.toml` in the current folder, or the file of `--settings <file>`.
The module holds the schema, so the program does not read the schema file.

## Parse and dump

```python
from app.shop_types import Cat, Pet, PetType, User
from vali import UNSET, ValidationError

user = User.parse_json(b'{"name": "Ada", "email": "a@b.c"}')
user.name                 # "Ada"
user.note is UNSET        # the data has no `note`; `None` is a `null`
user.dump()               # a dict, with the scalars of Python
user.dump_json()          # bytes

pet: Pet = PetType.parse({"kind": "cat", "lives": 9})
```

An object type is a class with `parse`, `parse_json`, `dump`, `dump_json` and `json_schema`.
Each other type has an object `<Name>Type` with the same functions.
`__types__` gives the object of each type by its name.

- `parse` takes a dict or an instance, runs all rules and gives a new instance.
- `mode="lax"` replaces the mode for one call, and `shape_only=True` checks the types but not the rules.
- The constructor does not check its arguments, and an attribute can change. `dump` and `dump_json` check the types, but not the rules. `parse` of an instance runs all rules.

| Schema | Python |
|---|---|
| `Int`, `BigInt` | `int` |
| `Float` | `float` (it also takes an `int`) |
| `Decimal` | `decimal.Decimal` |
| `Boolean` | `bool` |
| `String` | `str` |
| `DateTime` | `datetime.datetime` in UTC; one without a time zone is an error |
| `Date`, `Time`, `Duration` | `datetime.date`, `datetime.time`, `datetime.timedelta` |
| `Uuid` | `uuid.UUID` |
| `Bytes` | `bytes` |
| `Json` | `dict`, `list`, `str`, `int`, `float`, `bool` or `None` |

## Errors

```python
try:
    User.parse_json(b"{}")
except ValidationError as error:
    for issue in error.issues:
        issue.path          # ("name",)
        issue.code          # "required"
        issue.parameters    # {}
        issue.message       # text in English
```

`ValidationError` is a `ValueError`.
Its text has one line for each issue, and it does not hold the input value.
