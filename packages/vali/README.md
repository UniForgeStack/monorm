# vali

`vali` checks data against the types of one schema file, and gives typed objects in Python and TypeScript.
The Python package needs Python 3.11 or newer and no other package.
The npm package needs Node 22.12 or newer, or Bun, and has ES modules only.
It is not published yet.

## The schema

`shop.vali.prisma`:

```prisma
type PetKind = "cat" | "dog"

enum Role {
  admin
  member
}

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

type Invite {
  name  String @hook("noReservedName")
  email String @pattern("@")
  @@hook("allowedDomain")
}

type UserPatch = Partial<Omit<User, pets>>

type UserName = Pick<User, name>
```

A type operator makes a new object type from another one.
`Partial<T>` makes each field optional and removes its default, `Omit<T, a, b>` removes fields, and `Pick<T, a, b>` keeps only these fields.
The result keeps the rules, the checks, the hooks, `@@extra` and `@@mode` of `T`.
With [`@@extra(allow)`](#extra-keys) the result keeps the value of a removed field, so `Omit` does not hide it.
A check of `T` that names a removed field is a build error.

### Named types and lists

```prisma
type Sku = String @pattern("^[A-Z]{3}-[0-9]+$")

type Tags = String[] @length(max: 20)

type Matrix = Float[][]

type Item {
  sku    Sku
  other  Sku[]  @length(max: 5)
  scores Int?[]
}
```

A `type` line gives a name to a built-in type, an enum, a type of string literals, another named type, a list of any type, or a [map](#maps).
A line such as `type One = Extra`, where `Extra` is an object type, is a union with one member.

The marks `[]` and `?` stand after the name of a type, and you read them from left to right.

| Type | Meaning |
|---|---|
| `Int?[]` | a list with `null` items |
| `Int[]?` | a list, or `null` |
| `Int[][]` | a list of lists |

A `type` line cannot end in `?`: the field says if it takes `null`.

- A named type takes the rules `@length`, `@range`, `@pattern`, `@trim` and `@lower`, for the same types as a field. `@default`, `@optional`, `@alias`, `@check` and `@hook` belong to a field.
- On a list, `@length` counts the items of the outer list, and each other rule is for the innermost items. For the length of an inner list, or of each text in a list, give the inner type a name with its own `@length`.
- A field adds its rules to the ones of its named type, and it cannot remove one. First `@trim` and `@lower` run, then the other rules. In each of these two steps the named type is first, then the field. Each rule that fails gives its own issue.
- A default must obey the rules of the field and of its named type.
- In a check, a named type is the type that it names: `sku == other_text` compares two strings.
- A named type of a scalar, a list or a map cannot be a member of a union, or the target of a spread or a type operator.
- A named type cannot hold itself, unless an object type is between: `type Tree = Node[]` with a field `children Tree` in `Node` is correct.

Each named type has the functions of an object type: `TagsType.parse(["a"])` in Python and `Tags.parse(["a"])` in TypeScript.
The path of an issue in a list starts with the index.
In the JSON Schema a named type is one entry of `$defs`, and a field has a `$ref` to it.

### Maps

```prisma
type Prices = Map<Decimal>

type Product {
  prices Prices
  labels Map<String> @length(max: 50) @default({})
  stock  Map<Map<Int?>>[]?
}
```

`Map<V>` is an object with free keys and values of the type `V`. `V` is each type that a field can have, with its marks `[]` and `?`.
A map stands on a field and in a `type` line.

- A key is a text, and it has no rule. A `null` value needs `Map<V?>`.
- `@length` counts the entries, and each other rule is for the innermost values, as for a list. For the length of each text in a map, give the text type a name with its own `@length`.
- The only default is `{}`. A check compares a map with `null` only.
- The path of an issue has the key: `prices.lamp`.
- The entries keep their order. JavaScript itself puts the keys that look like an index, such as `"10"`, first and in the order of the numbers.
- In the JSON Schema a map has `additionalProperties` with the schema of `V`, and `@length` gives `minProperties` and `maxProperties`.

### Extra keys

`@@extra` says what a type does with a key that it does not have.

| Option | Meaning |
|---|---|
| `@@extra(ignore)` | drops the key; this is the default of the [settings](#the-settings) |
| `@@extra(forbid)` | gives an issue `extra` |
| `@@extra(allow)` | keeps the key with its JSON value |

```prisma
type Event {
  id   Int
  kind String @alias("type")
  @@extra(allow)
}

type PublicEvent = Omit<Event, kind>
```

- No rule applies to an extra key, and its value can be `null`. The [limits](#limits) count it.
- The extra keys come after the fields, in their order. `dump` writes them there too.
- An extra key with the name or the key of a field is an issue `extra`, so that no value is lost.
- In Python an object has them in the attribute `extra`, a `dict[str, Any]`, and the constructor takes `extra=`. An `extra` that is not a `dict` with `str` keys is an issue `type` at the object. A field of such a type cannot have the name `extra`: give it another name and `@alias("extra")`.
- In TypeScript they are keys of the object, and its type has `& { [key: string]: unknown }`.
- A type operator keeps the option, and a spread does not copy it.
- JSON Schema has `additionalProperties: true`.

**`Omit` with `allow` does not hide a field.**
A removed field is an extra key, so `PublicEvent` above keeps the value of `type` and `dump` writes it.
To hide a field, use a type with `@@extra(ignore)`.

### Descriptions

```prisma
/// A person who has an account.
type User {
  /// The name that other users see.
  name String
}
```

The `///` lines directly above a `type`, an enum, a union, a named type, a type operator, a field or an enum value are its description.
An empty line or a `//` line between them and the target ends the link, and a `///` after code on the same line is a plain comment.

A `///` text goes to each client that reads the JSON Schema, such as a model that fills the data. Use `//` for private notes.

- JSON Schema has it as the `description` of the type and of the property.
- The Python module has it as the docstring of the class, and as a string after the annotation of the field or after the alias of the type.
- The TypeScript module has it as a `/** */` comment.
- The descriptions of enum values are only in the generated code.

A spread and a type operator keep the description of each field. The description of their target type is not the one of the result.

## The settings

`vali.toml`:

```toml
schema = "shop.vali.prisma"
mode = "strict"
extra = "ignore"

[python]
output = "app/shop_types.py"
hooks = "app.hooks"

[typescript]
output = "src/shop-types.ts"
hooks = "./hooks.js"
```

Name one output or both.
`hooks` is the module with the functions of the [hooks](#hooks), as an import in the generated module has it.
A schema with a hook needs it for each output.

The settings can also be in `[tool.vali]` of `pyproject.toml` or in `"vali"` of `package.json`, but in one of the three only.
Each path starts at the folder of the settings file.
`mode` is `strict` (the default) or `lax`.
[Lax mode](../../crates/vali/src/lib.rs) reads more forms of a scalar, such as `"5"` for an `Int`: the table is in the documentation of the crate.

`extra` is `ignore` (the default) or `forbid`: what a type with no `@@extra` does with a key that it does not have.
`ignore` drops the key, and `forbid` gives an issue `extra`.
[`allow`](#extra-keys) is only for a type.

### Built-in names

The built-in types (`DateTime`, `Date`, `Time`, `Duration`, `Uuid`, `Json`, `Decimal`, `Bytes`), `Map` and the type operators are default imports of each schema.
A type of your own with such a name is an error, as for two types with one name.
To use the name, exclude the built-in one in the settings:

```
[std]
exclude = ["Date"]
```

`std.` before the name always gives the built-in one:

```
type Date {
  year Int
}

type Event {
  day   Date
  start std.Date
}
```

`import = false` in the place of `exclude` excludes all of them.
`Int`, `BigInt`, `Float`, `Boolean` and `String` are part of the language: a schema always has them.
A generated module keeps the names that its schema imports, so a later version with more built-in types still reads it.

## Generate

```bash
python -m vali generate                  # write each module that the settings name
python -m vali generate --check          # write nothing; exit code 1 when a module is old
python -m vali json-schema User          # print the JSON Schema of the input
python -m vali json-schema User --output-mode   # print the JSON Schema of what `dump_json` gives
python -m vali json-schema Pet --openapi        # add the `discriminator` of OpenAPI to each union that has one
python -m vali json-schema User --target draft-07   # write draft-07 in place of draft 2020-12
```

`--openapi`, `json_schema(openapi=True)` and `jsonSchema({ openapi: true })` add `{"propertyName": ..., "mapping": {...}}` next to the `oneOf` of a union.
The default output does not have it, because Ajv in its default strict mode refuses an unknown keyword.
The values of `mapping` point into `$defs`, or into `definitions` in draft-07. A tool that moves the types must also change these values.

The targets are `draft-2020-12`, which is the default, and `draft-07`.
`--target`, `json_schema(target="draft-07")` and `jsonSchema({ target: "draft-07" })` take one of them, and so does `~standard` of [TypeScript](#standard-schema). Another target is an error.
Draft-07 has `definitions` in place of `$defs`, and a `$ref` with other keywords beside it is in an `allOf`.

`npx vali` has the same commands and does the same: each of the two command lines writes the Python and the TypeScript module.
Each command reads `vali.toml` in the current folder, or the file of `--settings <file>`.
The module holds the schema, so the program does not read the schema file.

## What the check does first

- `@length` of a list or a map counts first, at each level of a list of lists. A list with too many items has only the issue `length`, one for each `@length` that fails, and its items are not checked. A list with too few items has the issue `length`, and then its items are checked. The same is true for the entries of a map.
- An object in JSON text that has a key two times is an error `json` in both modes, at the line and the column of the second key. A value that the host already read (`JSON.parse`, `json.loads`, a `jsonb` column) has no such keys left to find.
- `shape_only` (`shapeOnly`) checks no rule. It also drops a key that `forbid` does not permit, with no issue, and keeps one that `allow` keeps. The name of a field with an `@alias` stays an issue.

## Limits

A check has fixed limits, so that a hostile value cannot use all the memory or the stack.

- 128 levels of lists, maps and objects. Each list in a list is a level. A deeper value, or a cycle, gives one issue with the code `depth`.
- 10,000,000 values in the lists, maps and objects that `parse`, `dump` and `dump_json` (`dumpJson`) take. A list that is in two places counts two times, and each item of a sparse array counts. More values give one issue with the code `size`.
- 10,000,000 values in all the hook calls of one `parse`. Each call gets its own copy, so a value in an object with a hook that is in another object with a hook counts two times. More values give one issue with the code `size`, and no hook runs.
- 200 marks `[]` and `?` and levels of `Map<...>` in one type. More marks are a build error.
- 200 levels of parentheses and operators in an expression of the schema, and 200 levels of type operators. Each operator of a chain such as `a | b | c` is a level. More levels are a build error.
- 1,000 issues in one result. The check and the hooks stop there.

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
- The keys of a dict are the names of the data, so with `@alias` they are not the names of the fields. The name of such a field is an issue `extra`, so that no value is lost. Use `dump` before a second `parse` of a dict that has the names of the fields.
- An exception that the code of a value raises, such as one of a property, goes out of `parse` as it is.
- The result of `parse` and `dump` can hold the same scalar objects as the input, because Python cannot change them: `str`, `int`, `float`, `bytes`, `UUID`, `datetime`, `date`, `time`, `timedelta` and `Decimal`. The lists, dicts and instances are always new.
- A `datetime` with another time zone than UTC gives a new object in UTC.
- `parse_json` holds the GIL for the full read, so other threads wait.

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
| `T[]` | `list[T]` |
| `Map<V>` | `dict[str, V]`; a key that is not a `str` is an issue `type` at the path of the map |

A `Float` in JSON text has the form of Python's `repr`, also in TypeScript: `1.0`, `1e-07`, `1e+300`.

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

Each type of the schema is a type and an object with `parse`, `parseJson`, `check`, `dump`, `dumpJson` and `jsonSchema`.
An enum is an object of its members, so its functions are in `<Name>$Type`.
`types` gives the object of each type by its name.

- `parse` takes `unknown` and gives a new plain object. `<Name>Input` is the type of the data: a field with a default can be absent, and a key is the one of `@alias`.
- A value that `parse` gave has the names of the fields. `parse` reads the keys of the JSON, so use `check` to check such a value again: it is `parse` with the names of the fields. A key of the other kind is an issue `extra` in both, so that no value is lost.
- The options are `{ mode: "lax", shapeOnly: true, context }`.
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
| `T[]` | `T[]` |
| `Map<V>` | `Record<string, V>`; the key `__proto__` is an own property and changes no prototype |

A `Date` has milliseconds, so a `Date` of a `DateTime` or a `Time` that `parse`, `parseJson` or `check` gave keeps its microseconds in two hidden properties, `date:micros` and `date:micros-ms`.
`dump` and `dumpJson` write them, and a check compares them. A copy (`new Date(date)`) and a `Date` whose time changed do not have them.
A `Decimal` that `parse`, `parseJson` or `check` gave keeps the zeros at its end: `"1.50"` goes out as `"1.50"`, as in Python. `decimal.js` itself drops them, so `new Decimal("1.50")` and the result of a calculation go out without them.
A number in a `Json` value is the one of `JSON.parse`, so a number with more digits than a `number` has loses them.
Also, `parseJson` reads `1e999` in a `Json` value as `Infinity`, and `dumpJson` of that value then throws a `ValidationError`.
JavaScript puts the keys of an object that look like an index, such as `"10"`, first and in the order of the numbers. So a `Json` object, a map and the keys of `@@extra(allow)` can come out of `dumpJson` in another order.

## Standard Schema

Each type object of TypeScript is a [Standard Schema](https://standardschema.dev), so a library that takes one needs no adapter.
It is a Standard JSON Schema too.
For an enum, the schema is `<Name>$Type`, not the object of its members.

```ts
import { Role$Type } from "./shop-types.js";

const result = User["~standard"].validate({ name: "Ada", email: "a@b.c" }, { libraryOptions: { mode: "lax" } });
if (result.issues) result.issues[0]?.path;
else result.value.name;

User["~standard"].jsonSchema.input({ target: "draft-07" });
Role$Type["~standard"].jsonSchema.output({ target: "draft-2020-12" });
```

- `validate` is `parse`: it reads the keys of the data, and it runs each rule and hook. It is synchronous.
- `validate` gives `{ value }` or `{ issues }`. An issue has `message`, `path`, `code` and `parameters`. It throws no `ValidationError` for the data, and an exception of a hook goes out as it is.
- `libraryOptions` of `validate` can have `mode` and `context`. With no option, the mode is the one of the schema.
- `InferInput` gives `<Name>Input`, and `InferOutput` gives `<Name>`.
- `jsonSchema.input` and `jsonSchema.output` take the [target](#generate). Another target throws an error.
- The result of `jsonSchema` has no list of the gaps, because the interface has no place for it. Read `jsonSchema({ target })` for them.

`Type<T, I = T>` has the output type and the input type.
So `Type<User>` does not take a type object whose input type differs from `User`: write `Type<User, UserInput>`, or `Type<unknown>` for each type.

## Hooks

A hook is your function for a check that the schema cannot say.
`@hook("noReservedName")` on a field gives it the value of the field, and `@@hook("allowedDomain")` on an object type gives it the object.
Python looks for the function with the `snake_case` form of the name, and TypeScript for the name as it is.

```python
# app/hooks.py
from collections.abc import Iterable

import vali

from app.shop_types import Invite


def no_reserved_name(name: str, context: object) -> Iterable[vali.Issue] | None:
    if name == "admin":
        return [vali.Issue((), "reserved", {}, "the name is reserved")]
    return None


def allowed_domain(invite: Invite, context: object) -> Iterable[vali.Issue] | None:
    if isinstance(context, str) and not invite.email.endswith("@" + context):
        return [vali.Issue(("email",), "domain", {"allowed": context}, "the domain is not allowed")]
    return None
```

```python
from app.shop_types import Invite

try:
    Invite.parse({"name": "Ada", "email": "ada@other.org"}, context="example.com")
except ValidationError as error:
    assert error.issues[0].path == ("email",)
```

```ts
// src/hooks.ts
import type { Issue } from "vali";
import type { Invite } from "./shop-types.js";

export const noReservedName = (name: string): Issue[] | undefined => {
  if (name === "admin") return [{ path: [], code: "reserved", parameters: {}, message: "the name is reserved" }];
};

export const allowedDomain = (invite: Invite, context: unknown): Issue[] | undefined => {
  if (typeof context === "string" && !invite.email.endsWith(`@${context}`)) {
    return [{ path: ["email"], code: "domain", parameters: { allowed: context }, message: "the domain is not allowed" }];
  }
};
```

```ts
import { Invite } from "./shop-types.js";

try {
  Invite.parse({ name: "Ada", email: "ada@other.org" }, { context: "example.com" });
} catch (error) {
  if (!(error instanceof ValidationError) || error.issues[0]?.code !== "domain") throw error;
}
```

- The result is nothing or a list of issues. The path of an issue starts at the value that the hook got, and has the names of the fields.
- The second argument is the `context` of the call of `parse`: `None` or `undefined` without one.
- A hook only checks. It gets its own copy of the value, so a change that it makes is not in the result of `parse`.
- The hooks of an object run after its rules and checks. The hooks of the objects in it are first, then those of its fields, then its own.
- A hook does not run when its value has an issue. A second hook of a value does not run after an issue of the first one. A hook of a field does not run for `null` or for an absent key, also when the field has a default.
- A hook is synchronous. A coroutine, a promise or another wrong result is a `TypeError`. An exception that a hook raises goes out of `parse` as it is.
- Only `parse`, `parse_json` (`parseJson`) and the `check` of TypeScript run hooks. `dump`, `shape_only` (`shapeOnly`) and the commands do not.
- The generated module has a type for each hook, such as `AllowedDomainHook`, and the type checkers compare your function with it.
- Python imports the hooks at the first `parse` that needs them, so the module of the hooks can import the generated one.
- A JSON Schema cannot say what a hook does, so each hook is one of its gaps.

## What stays stable

A new version keeps these:

- the codes of the issues, and the names of their parameters
- the tables of the conversions, of the strict and the lax mode
- the keys of the result of `dump`

These can change in each version:

- the text of a message
- the layout of `$defs` in a JSON Schema
- the content of a generated file: run `generate` again

The functions of TypeScript are synchronous and stay so, also in a later build for the browser.
The Rust crate is not a public package.
