# monorm.json

Gives a `Json` column a type of your validator schema: the write checks the value, and the read gives the generated class.
It adds the field attribute `@json.type("<package>.<Type>")`.

## Install

Nothing to install for the extension.
It ships inside the one `monorm` wheel (Python module `monorm_json`) and the one `monorm` npm package (`monorm/extensions/json`).
The Rust crate is `monorm-json` (`publish = false`).
Your generated types import the validator, so your project must have it.
The validator is not published yet: it is in this repository, in [`packages/vali`](../../packages/vali/README.md).

## Smallest example

```prisma
model Owner {
  id  Int   @id @default(autoincrement())
  pet Json? @json.type("shop.Pet")
}
```

The generator needs to know where the generated types live.
Add the package map to `monorm.toml`, then run `python -m monorm generate`:

```toml
[json.python]
"shop" = "app.shop_types"

[json.typescript]
"shop" = "./gen/shop_types.js"
```

```python
from app.shop_types import Cat
from schema import Owner  # written by `monorm generate` for `schema.prisma`

await Owner.objects.using(db).insert(pet=Cat(kind="cat", lives=9))
owner = await Owner.objects.using(db).get(Owner.id == 1)
print(owner.pet.lives)
```

```ts
import { Owner } from "./models.js"; // written by `npx monorm --schema schema.prisma generate typescript -o models.ts`

await Owner.objects.using(db).insert({ pet: { kind: "cat", lives: 9 } });
const owner = await Owner.objects.using(db).get(Owner.id.eq(1));
if (owner?.pet?.kind === "cat") console.log(owner.pet.lives);
```

## How it works

**Pass.** `monorm.json.fields` runs in the `behavior` phase.
For each `@json.type` it writes one field adapter record: adapter `json.type.v1`, option `type` (the full type name).
A view of the model (`@@proxy.of`) gets a copy of the record.

**What the pass checks.**
It refuses a field that is not `Json`, a list, a field inside a nested type, a bad type name, and a second adapter on the same field.
It does not read the schema of the validator.

**SQL.** None.
The column, its filters and its `@check` are those of an ordinary `Json` column.

**Runtime.** The adapter is in the bindings: `integration/python/src/monorm_json/model.py` and `integration/typescript/src/model.ts`.
A write checks the shape and all rules, and stores the JSON of the value.
A read checks the shape only, so a row that an older rule accepted still loads.
An error never holds the value.

## Layout

```
extensions/json/
  Cargo.toml                 crate monorm-json
  monorm-extension.toml      manifest: one pass, one attribute, one field adapter in two languages
  src/lib.rs                 the pass and its unit tests
  integration/python/src/monorm_json/     the adapter and JsonError
  integration/typescript/src/             the adapter and JsonError
```

The end-to-end tests are `languages/python/tests/test_json_field.py` and `languages/js/test/json/`.
Their types come from `fixtures/json-types/`.
They need the validator of this repository in the environment:

```bash
cargo test -q -p monorm-json
(cd packages/vali/python && maturin develop) && python -m pytest -q languages/python/tests/test_json_field.py
(cd packages/vali/js && npm ci && npm run build:native && npm run build)
(cd languages/js && npm test)   # builds test/json and links the validator into dist/
(cd fixtures/json-types && python -m vali generate)   # rebuilds the committed generated types
```

## More

The package map, each error and the limits: [docs/extensions/json.md](../../docs/extensions/json.md).
