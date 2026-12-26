# vali

`vali` checks data against the types of one schema file, and gives typed objects in Python and TypeScript.
The Python package needs Python 3.11 or newer and no other package.
The npm package needs Node 22.12 or newer, or Bun, and has ES modules only.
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

[typescript]
output = "src/shop-types.ts"
```

Name one output or both.

The settings can also be in `[tool.vali]` of `pyproject.toml` or in `"vali"` of `package.json`, but in one of the three only.
Each path starts at the folder of the settings file.
`mode` is `strict` (the default) or `lax`.
[Lax mode](../../crates/vali/src/lib.rs) reads more forms of a scalar, such as `"5"` for an `Int`: the table is in the documentation of the crate.

## Generate

```bash
python -m vali generate                  # write each module that the settings name
python -m vali generate --check          # write nothing; exit code 1 when a module is old
python -m vali json-schema User          # print the JSON Schema of the input
python -m vali json-schema User --output-mode   # print the JSON Schema of what `dump_json` gives
```

`npx vali` has the same commands and does the same: each of the two command lines writes the Python and the TypeScript module.
Each command reads `vali.toml` in the current folder, or the file of `--settings <file>`.
The module holds the schema, so the program does not read the schema file.

## Limits

A check has fixed limits, so that a hostile value cannot use all the memory or the stack.

- 128 levels of lists and objects. A deeper value, or a cycle, gives one issue with the code `depth`.
- 10,000,000 values in the lists and objects that `parse`, `dump` and `dump_json` (`dumpJson`) take. A list that is in two places counts two times, and each item of a sparse array counts. More values give one issue with the code `size`.
- 1,000 issues in one result. The check stops there.

## Parse and dump in Python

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
- The keys of a dict are the names of the data, so with `@alias` they are not the names of the fields. Use `dump` before a second `parse` of a dict that has the names of the fields.
- An exception that the code of a value raises, such as one of a property, goes out of `parse` as it is.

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

A value that the core cannot hold gives an issue with the code `type`.
Examples are `timedelta.max`, because a `Duration` has 64 bits of microseconds, and `Decimal("1E+1000")`.

### Errors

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
A key that is not a plain name is in quotation marks in the text.

## Parse and dump in TypeScript

```ts
import { ValidationError } from "vali";
import { Pet, User, type UserInput } from "./shop-types.js";

const input: UserInput = { name: "Ada", email: "a@b.c" };
const user = User.parse(input);
"note" in user; // false: the data has no `note`; `null` is a `null`
User.dump(user); // an object, with the scalars of JavaScript
const text = User.dumpJson(user);
User.parseJson(text);

const pet: Pet = Pet.parse({ kind: "cat", lives: 9 });
if (pet.kind === "cat") pet.lives;

try {
  User.parseJson("{}");
} catch (error) {
  if (error instanceof ValidationError) error.issues[0]?.path; // ["name"]
}
```

Each type of the schema is a type and an object with `parse`, `parseJson`, `dump`, `dumpJson` and `jsonSchema`.
An enum is an object of its members, so its functions are in `<Name>$Type`.
`types` gives the object of each type by its name.

- `parse` takes `unknown` and gives a new plain object. `<Name>Input` is the type of the data: a field with a default can be absent, and a key is the one of `@alias`.
- A value that `parse` gave has the names of the fields. With `@alias`, use `dump` before a second `parse`.
- The options are `{ mode: "lax", shapeOnly: true }`.
- `dump` and `dumpJson` check the types, but not the rules.
- A property with the value `undefined` is absent. A class instance, a `Map` and a `Set` are not objects of the data.

| Schema | TypeScript |
|---|---|
| `Int`, `Float` | `number` |
| `BigInt` | `bigint` |
| `Decimal` | `Decimal` of `decimal.js`, which `vali` exports too |
| `Boolean`, `String`, `Uuid` | `boolean`, `string`, `string` |
| `DateTime` | `Date` |
| `Date`, `Time` | `Date` at midnight UTC, and `Date` on 1970-01-01 UTC |
| `Duration` | `Duration` of `vali`: `micros`, `Duration.parse(text)`, `Duration.fromMicros(micros)`, `toString()`, `toJSON()` |
| `Bytes` | `Uint8Array` |
| `Json` | `JsonValue` of `vali` |

A `Date` has milliseconds, so `parseJson` cuts the microseconds of a `DateTime` and a `Time`.
`decimal.js` does not keep the zeros at the end: `"1.50"` goes out as `"1.5"`. Python keeps them.
A number in a `Json` value is the one of `JSON.parse`, so a number with more digits than a `number` has loses them.
Also, `parseJson` reads `1e999` in a `Json` value as `Infinity`, and `dumpJson` of that value then throws a `ValidationError`.
JavaScript puts the keys of an object that look like an index, such as `"10"`, first and in the order of the numbers. So a `Json` object can come out of `dumpJson` in another order.
