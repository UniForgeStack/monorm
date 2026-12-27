# `vali` benchmark

`run.sh` times the four operations of `vali` (`parse_json`, `parse`, `dump_json`, `dump`) for one item and for 1,000 items.
Python runs against Pydantic and msgspec, and Node and Bun run against Zod.

```bash
bench/vali/run.sh                 # builds, then a minute of measurement for Python and half a minute for each of Node and Bun
bench/vali/run.sh --skip-build    # the measurement only
bench/vali/build/venv/bin/python bench/vali/bench.py --case dates --seconds 8    # one case
```

`(cd packages/vali/python && maturin build --release --pgo)` builds the wheel with a profile of this benchmark ([`pgo.sh`](../../packages/vali/python/pgo.sh)).
It needs maturin 1.16 or later and the `llvm-tools` component of rustup. CI does not run it, and the committed results do not use it.

## Method

- `parse_json` and `parse`: all libraries check the same types and rules, and all read in their strict mode.
- `dump_json` and `dump`: `vali` checks the types and not the rules.
  Zod has schemas with the types and without the rules here, so it does the same checks.
  Pydantic and msgspec do not check the types there: Pydantic only warns about a wrong type, and msgspec says nothing.
- [`types.vali.prisma`](types.vali.prisma) has the types of `vali`; [`bench.py`](bench.py) and [`js/bench.ts`](js/bench.ts) have the others.
- Before a measurement the script compares the results of the libraries. A difference stops the run.
- The libraries run one after the other in each round, and the best round of each counts. A loaded machine changes the times more than the ratios.
- `Fast path` tells if `vali` read the input in one pass. The other inputs take the full check.
- `dump` gives objects of `UUID`, `datetime`, `date` and `Decimal` in all three Python libraries, not texts. msgspec does this with `builtin_types`.

## Cases

| Case | Input |
|---|---|
| users | Texts and numbers with rules, a list of texts and an object in the object |
| dates | `Uuid`, `DateTime`, `Date` and `Decimal` (Python only: the TypeScript libraries give different values) |
| union | An object with one of two types, by the text in `kind` |
| defaults | Four of five keys are absent |
| unknown key | A user with one more key, which the libraries ignore |
| long texts | A text of about 2,000 characters with escapes |
| type check | A rule for two fields together |
| now | An absent key with `@default(now())` (Python only) |
| map | A `Map` with five numbers (Python only) |
| extra keys | Three keys that `@@extra(allow)` keeps (Pydantic only: msgspec cannot keep them) |
| hook | A `@hook` and a `@check`; each library calls a Python function with the same rule (Python only) |
| 8 threads | The 1,000 users in 8 threads at the same time (Python only) |
| type hook | A `@@hook` on the type; each library calls a Python function with the same rule (Python only) |
| list hook | A `@hook` on a list of texts (Python only) |
| one issue | The last user has a wrong number, and each library refuses the input (Python only) |
