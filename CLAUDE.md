# Working on this repo

Outside contributors: read [CONTRIBUTING.md](CONTRIBUTING.md). It has the same checks (keep the two lists in step) and the PR rules.

## Git

- Commit directly on `main` and push to `origin main`. No feature branches or pull
  requests unless asked for one.
- Before committing, run the checks below and keep them green.

## Tests

- Always prefer bulk database actions in tests and fixtures to reduce database
  round trips: batch inserts with `insert_many()` / `insertMany()`, and use bulk
  updates or deletes where applicable. Use individual operations when their
  behavior is what the test verifies or later operations depend on earlier results.

## Checks

```bash
service postgresql start          # the test database (postgres:postgres@localhost/orm_test)
psql -U postgres -h localhost -c 'CREATE DATABASE orm_docs' && export ORM_DOCS_DATABASE_URL=postgres://postgres:postgres@localhost/orm_docs   # a disposable database for the PostgreSQL guide example; without it that example is skipped
. .venv/bin/activate && uv pip install maturin pytest pytest-xdist 'pytest-asyncio>=1.1' pydantic 'protobuf>=7.36.2' mypy pyright   # the wheel builder and the test tools
python languages/python/packaging/stage.py   # the extension libraries of this platform, for the one wheel
maturin develop                   # the one `monorm` package: engine, built-in extensions and auth
(cd packages/vali/python && maturin develop) && (cd packages/vali/js && npm ci && npm run build:native && npm run build)   # the validator: the Python and TypeScript tests of the `json` extension use it
python -m pytest -q               # Python end-to-end, SQL shape and typing tests
cargo test -q && cargo clippy -q -p schema-syntax -p vali -p vali-python -p vali-node -p monorm-core -p monorm-engine -p monorm-python -p monorm-node -p monorm -p monorm-extension-package -p monorm-admin
mypy --strict languages/python/monorm && pyright languages/python/monorm
(cd packages/vali/python && maturin develop && python -m pytest -q tests && mypy --strict vali tests && pyright vali)   # the Python package of the validator
(cd packages/vali/js && npm ci && npm run build:native && npm run typecheck && npm test && npm run test:bun && npm run check:pack)   # the npm package of the validator, also from its tarball in an empty folder; needs node and bun
cd languages/js && npm install && npm run assemble   # the TypeScript package (languages/js/): Node addon and built-in extension libraries
npm test && npm run test:bun && npm run typecheck
(cd create-monorm && npm test)   # the create-monorm package: bin.js into a temporary directory
cd ../..
python -m pytest -q apps/auth/python/tests
python extensions/inherit/tests/public/python.py
python extensions/query-defaults/tests/public/python.py
python extensions/scope/tests/public/python.py
python extensions/history/tests/public/python.py
(cd languages/js && node ../../extensions/inherit/tests/public/node.mjs)
(cd languages/js && node ../../extensions/query-defaults/tests/public/node.mjs)
(cd languages/js && node ../../extensions/scope/tests/public/node.mjs)
(cd languages/js && node ../../extensions/history/tests/public/node.mjs)
scripts/check-extension-packages.sh  # needs uv, maturin, node and bun; builds the one wheel and the one tarball and installs them in fresh Python, Node and Bun consumers; PostgreSQL and SQLite
scripts/check-init.sh  # needs the local `maturin develop` and `npm run assemble` builds, node and bun; `monorm init` on SQLite: a Python project runs, a TypeScript project runs on Node and Bun, `create-monorm` wraps it
(cd crates/admin/ui && npm ci && npm test && npm run build && npm run size && test -z "$(git status --porcelain -- dist)")   # the pure-logic unit tests (display and dates), and the committed dist equals a fresh build (Node 24, as in CI)
(cd crates/admin/ui/e2e && npm ci && npm run install-browser && npm test)   # the admin UI in a real browser (Playwright 1.65.0, Chromium): `python -m monorm admin` on SQLite, login, a list and a detail; needs the local `maturin develop` build
python3 -m unittest scripts/tests/test_check_extension_names.py && python3 scripts/check-extension-names.py  # host crates name no extension
python3 -m unittest scripts/tests/test_check_app_names.py && python3 scripts/check-app-names.py  # core names no admin or app, the admin names no app or extension
cargo package -p monorm      # the crate that extension authors get from crates.io
python3 scripts/rename/rename.py --check   # no old project name in the tree
python3 -m unittest scripts/tests/test_package_metadata.py   # publish metadata of every package
python3 -m unittest scripts/tests/test_check_glibc.py scripts/tests/test_release_versions.py   # glibc floor check and release scripts
MONORM_BENCH_SMOKE=1 python3 -m unittest scripts/tests/test_internal_bench.py   # bench/internal/run.sh --quick on SQLite: every case and path has a number, the equality check ran
python3 -m unittest scripts/tests/test_ci_affected.py   # the map from changed files to the CI check groups
python3 -m unittest scripts/tests/test_check_test_twins.py && python3 scripts/check-test-twins.py   # every Python test case has a TypeScript twin and the other way round, or an entry with a reason in languages/test-twins.toml
python3 -m unittest scripts/tests/test_check_thin_bindings.py && python3 scripts/check-thin-bindings.py   # no SQL statement text and no admin config shape check in the language bindings: the Rust core builds all SQL and checks the config
python3 -m unittest scripts/tests/test_admin_types.py   # the generated admin config types (`_admin_types.py`, `admin-types.ts`) and UI types (`crates/admin/ui/src/generated/api-types.ts`) equal a fresh `python3 scripts/gen-admin-types.py` from the Rust structs
python3 scripts/ci/check_links.py   # every relative link in a Markdown file points to a file in the tree
python3 scripts/release/versions.py check --allow-tbd   # every version site agrees with pyproject.toml
```

Regenerate the example models after changing code generation:
`cd examples/blog && python -m monorm generate -o models.py`, and for TypeScript
`cargo run -q -p monorm-cli -- --schema examples/blog/schema.prisma generate typescript`
and the same with `-o languages/js/test/blog/models.ts --import ../../src/index.js`
(a test checks both are current).
