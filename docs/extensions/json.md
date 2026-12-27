# Typed Json fields

A typed Json field is a `Json` column whose value has a type of your validator schema.
The extension adds one attribute, `@json.type("<package>.<Type>")`, and no SQL: the column is an ordinary `Json` column.
The generated model types the field as your generated class, enum or union.
A write checks the value. A read gives the generated value, not a plain dict or object.

**Enable:** nothing to install for the extension. `monorm.json` is built into the `monorm` Python wheel (runtime module `monorm_json`) and the `monorm` npm package (`monorm/extensions/json`).
Its adapter is `json.type.v1`. The Python module is `monorm_json.model`, the TypeScript module is `monorm/extensions/json/model`.
Your generated types import the validator, so your project must have it. The host does not have it and does not install it.
The validator is not published yet. It is in this repository, in [`packages/vali`](../../packages/vali/README.md), under a working name.
To use another validator, see [Another validator](#another-validator).
How it works, the layout and the tests: [`extensions/json/README.md`](../../extensions/json/README.md).

## Schema

The types are in a schema of the validator:

```text
type Pet = Cat | Dog

type Cat {
  kind  "cat"
  lives Int @range(min: 1)
}

type Dog {
  kind "dog"
  name String
}
```

Generate the types with the generator of the validator, then name a type in the schema of the ORM:

```prisma
model Owner {
  id  Int   @id @default(autoincrement())
  pet Json? @json.type("shop.Pet")
}
```

`@json.type("<package>.<Type>")` has one required positional argument and no other argument.
The package is a name that you choose for one generated module. The last part is the name of the type in that module.
It can also name a list, a map or a scalar: with `type Tags = String[]` in the schema of the validator, `@json.type("shop.Tags")` stores a JSON list.
Each identifier starts with a letter or `_` and has only letters, digits and `_`.
A view (`@@proxy.of`) of the model gets the same field and the same adapter.
`@check` and the other attributes of a `Json` field stay available.

The schema load refuses a typed Json field in these cases:

| Cause | Message |
|---|---|
| The field is not `Json` | `a Json field is required` |
| A list | `a list of typed Json fields is not supported; use a list type of the validator schema`. The host refuses `Json[]` first |
| A field inside a nested `type` | `a typed Json field inside a nested type is not supported` |
| A name such as `Pet`, `shop.` or `shop..Pet` | `the full type name is required, for example "pkg.Type"` |
| Two adapters on one field | `duplicate field adapter` |

## The package map

The generator imports each type from your generated module.
The map has one entry for each package and language, in `monorm.toml`, `[tool.monorm]` in `pyproject.toml`, or `"monorm"` in `package.json`:

```toml
[json.python]
"shop" = "app.shop_types"

[json.typescript]
"shop" = "./gen/shop_types.js"
```

The longest matching package prefix wins.
A type whose package has no entry is an error of `monorm generate`: ``Owner.pet: shop.Pet has no entry in `json.python`; add the module of its package`` (TypeScript: `json.typescript`).
Only `monorm generate` reads the settings. The generated module holds the import.
Without the generated module, `monorm.loads` gives the plain `Json` field: the generated code installs the adapter.

## Use

Python:

```python
from app.shop_types import Cat
from schema import Owner  # written by `python -m monorm generate` for `schema.prisma`

owner = await Owner.objects.using(db).insert(pet=Cat(kind="cat", lives=9))
owner.pet.lives                                              # 9
await Owner.objects.using(db).insert(pet=None)               # a nullable column takes None
```

TypeScript (`npx monorm --schema schema.prisma generate typescript -o models.ts`):

```ts
import { Owner } from "./models.js";

const owner = await Owner.objects.using(db).insert({ pet: { kind: "cat", lives: 9 } });
if (owner.pet?.kind === "cat") owner.pet.lives;              // 9
```

**Write.** `insert`, `insert_many`, `update`, `update_many` and a save check each value against the shape and all rules of the type.
A value that fails is not sent to the database.
Plain JSON gets the same check. It has the keys of the JSON, so a field with `@alias` has the alias name there.
Plain JSON with the field name in place of the alias name is refused, and so is the load of such a row.
The column stores the JSON of the validator, with the alias names.

**Read.** A read checks the shape only.
A row that breaks a rule still loads, for example an old row after you made a rule stricter. The next write of that value is refused.
A row with a key that `@@extra(forbid)` does not permit also loads. The value does not have the key, so the next write drops it.
With `@@extra(allow)` the value has each unknown key, in Python in the attribute `extra`, and a write stores it again.
A stored JSON with a wrong shape, or a union member that the type does not have, raises a `JsonError`.
Python raises it at the first read of the attribute, so the load of the row still works. TypeScript raises it when the row loads.
SQL `NULL` gives `None` or `null` with no check.
A stored JSON `null` in a required column is a wrong shape. In a nullable column it reads as `None` or `null`, the same as SQL `NULL`.

**Not checked.** A `@default`, raw SQL and a write of another program do not go through the validator.
A change to a loaded value in place does not reach the database. Assign the value back and save.

## Errors

Each error is a `JsonError` (Python `monorm_json`, TypeScript `monorm/extensions/json`), a subclass of `FieldAdapterError`.
It has `model`, `field` and `issues`. Each issue has `path`, `code`, `parameters` and `message`.
The error and its issues do not hold the input value, because the value can be a secret. For the same reason the error has no cause.
A hook of the validator is your code: do not put the value in the message or the parameters of an issue that it returns.
If a hook raises an exception, the `JsonError` has only the name of the exception class and no issues.

| Cause | Message |
|---|---|
| A write of a value that fails the check | `Owner.pet: the value is not a valid shop.Pet: <issues>` |
| A read of a JSON with a wrong shape | `Owner.pet: the stored JSON does not have the shape of shop.Pet: <issues>` |
| The generated module lacks the type | Python: `Owner.pet: app.shop_types has no type Pet`. TypeScript: `Owner.pet: the module of shop.Pet has no type Pet` |
| The package map names another kind of module | `... is not a generated module of the validator` |
| TypeScript: a `BigInt` that a JSON number would round | `Owner.pet: the value is not a valid shop.Pet: a BigInt is outside the safe integers of JavaScript, and the Json column would round it` |
| An expression as the value, also a JSON merge | `an adapted field takes no expression` |

If the validator is not installed, the import of your generated types fails with the usual error of Python or Node for a missing module.

## Queries

The filters are those of a `Json` column. A filter compares the stored JSON, so it uses the alias names and does not go through the validator.
JSON path filters work on PostgreSQL only. `IS NULL` and `IS NOT NULL` work on both databases.
The JSON operators take a typed field as they take a plain `Json` field, with no cast in TypeScript: `Owner.pet.get("kind").eq("cat")`.
A column in a `select`, for example `select(Owner.pet)`, gives the raw JSON of the database: no check runs, and the value is not a generated value.

## Admin

The admin shows and edits the stored JSON, as for each `Json` field.
A save goes through the same check. A value that fails answers `422` with the message of the error, and writes nothing.

## Another validator

The extension uses only the public field adapter contract, so an extension for another validator needs no change in the host.
An adapter has three methods: `validate` gives the JSON to store, `decode` gives the value of a stored JSON, and `prepare` is for asynchronous work.

```python
from monorm.adapters import FieldAdapterError, register_field_adapter
from pydantic import BaseModel, ValidationError

class PydanticJson:
    def __init__(self, type_: type[BaseModel]):
        self.type = type_

    def validate(self, value):
        if value is None:
            return None
        try:
            return self.type.model_validate(value).model_dump(mode="json")
        except ValidationError:
            pass
        raise FieldAdapterError(f"the value is not a valid {self.type.__name__}")

    async def prepare(self, value):
        raise FieldAdapterError("prepare is not used")

    def decode(self, stored):
        return None if stored is None else self.type.model_validate(stored)

register_field_adapter(Owner, "pet", PydanticJson(Pet))
```

TypeScript has the same contract: `registerFieldAdapter(Owner._meta, "pet", adapter)` and the interface `FieldAdapter` of `monorm`.
To add an attribute and the types of the generated model, write an extension: its manifest has a `field_adapters` record with `resolve`, `value` and `input`.
See [the packaging contract](../contracts/optional-packaging.md) and the manifest [`extensions/json/monorm-extension.toml`](../../extensions/json/monorm-extension.toml).

## Limits

- The two languages must use the same schema of the validator. The ORM does not compare them.
- TypeScript: the `Json` column carries a number as a JavaScript number. A write of a larger `BigInt` is refused, and so is a read of one that Python wrote.
- TypeScript: a generated type is a plain object, so the adapter finds from its keys if it is a typed value or plain JSON. An object with keys of both kinds, a field name and an alias name, is refused.
- TypeScript: a `Decimal` that you make has no trailing zeros, so a write of `new Decimal("2.50")` stores `"2.5"`. A `Decimal` from a read and a string in plain JSON keep them. Python stores `"2.50"`.
- `monorm pull` reads the column as a plain `Json` field and writes no `@json.type`.
