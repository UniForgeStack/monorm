"""Native generators use the same explicit query-set mappings as the CLI."""

import ast
import inspect

import pytest

from monorm import _native


def test_native_generation_accepts_query_set_maps_and_matches_the_cli(tmp_path):
    schema = tmp_path / "schema.prisma"
    schema.write_text("model Post {\n id Int @id\n}\n")
    output = tmp_path / "models.py"
    args = ["--schema", str(schema), "generate", "python", "-o", str(output)]
    assert _native.cli(args) == 0
    baseline = (output.read_text(), output.with_suffix(".pyi").read_text())
    assert _native.generate_python(str(schema)) == baseline
    assert _native.generate_python(str(schema), None) == baseline
    assert _native.generate_python(str(schema), {}) == baseline

    assert _native.cli([*args, "--query-set", "Post=app.queries:PostQueries"]) == 0
    module, stub = _native.generate_python(str(schema), query_sets={"Post": "app.queries:PostQueries"})
    assert (module, stub) == (output.read_text(), output.with_suffix(".pyi").read_text())
    assert 'use_query_set(Post, "app.queries:PostQueries")' in module
    assert "from app.queries import PostQueries as _PostObjects" in stub
    assert "objects: ClassVar[_PostObjects]" in stub

    with pytest.raises(_native.SchemaError, match="no model Missing"):
        _native.generate_python(str(schema), {"Missing": "app.queries:PostQueries"})
    with pytest.raises(_native.SchemaError, match="module:Class"):
        _native.generate_python(str(schema), {"Post": "./queries.js#PostQueries"})


@pytest.mark.parametrize(
    "query_sets, message",
    [
        ({"Missing": "app.queries:PostQueries"}, "no model Missing"),
        ({"Post": "./queries.js#PostQueries"}, "module:Class"),
        ({"Post": "None:Q"}, "absolute module name"),
        ({"Post": "app.class:Q"}, "absolute module name"),
        ({"Post": "app:class"}, "module:Class"),
    ],
)
def test_generate_python_checks_query_sets(tmp_path, query_sets, message):
    schema = tmp_path / "schema.prisma"
    schema.write_text("model Post {\n id Int @id\n}\n")
    with pytest.raises(_native.SchemaError, match=message):
        _native.generate_python(str(schema), query_sets)


def test_generated_declarations_carry_label_and_comment_as_docstrings(tmp_path):
    schema = tmp_path / "schema.prisma"
    schema.write_text(
        "model Item {\n"
        "  id    Int    @id\n"
        '  title String @label("Headline") @comment("The \\"public\\" title")\n'
        '  note  String @comment("Ends a block */ and a \\\\ docstring \\"\\"\\"")\n'
        "  plain String\n"
        '  @@label("Catalog item")\n'
        '  @@comment("One thing for sale.")\n'
        "}\n"
    )
    _, stub = _native.generate_python(str(schema))
    cls = next(n for n in ast.parse(stub).body if isinstance(n, ast.ClassDef) and n.name == "Item")
    assert ast.get_docstring(cls) == "Catalog item\n\nOne thing for sale."
    docs = {}
    for node, nxt in zip(cls.body, cls.body[1:]):
        if isinstance(node, ast.AnnAssign) and isinstance(nxt, ast.Expr) and isinstance(nxt.value, ast.Constant):
            docs[node.target.id] = inspect.cleandoc(nxt.value.value)
    assert docs == {"title": 'Headline\n\nThe "public" title', "note": 'Ends a block */ and a \\ docstring """'}


def test_generated_enums_carry_label_and_comment_as_docstrings(tmp_path):
    schema = tmp_path / "schema.prisma"
    schema.write_text(
        "enum Grade {\n"
        '  fair @label("Fair play")\n'
        '  foul @comment("A foul.")\n'
        "  @@storage(text)\n"
        '  @@label("Verdict")\n'
        '  @@comment("How the match went.")\n'
        "}\n"
        "enum Rank {\n"
        '  low  @value(1) @label("Low */ rank") @comment("Rank one")\n'
        "  high @value(300)\n"
        "  @@storage(int)\n"
        "}\n"
        "model Match {\n  id Int @id\n  grade Grade\n  rank Rank\n}\n"
    )
    _, stub = _native.generate_python(str(schema))
    classes = {n.name: n for n in ast.parse(stub).body if isinstance(n, ast.ClassDef)}
    assert ast.get_docstring(classes["Grade"]) == "Verdict\n\nHow the match went."
    assert ast.get_docstring(classes["Rank"]) is None

    def member_docs(cls):
        docs = {}
        for node, nxt in zip(cls.body, cls.body[1:]):
            if isinstance(node, ast.Assign) and isinstance(nxt, ast.Expr) and isinstance(nxt.value, ast.Constant) and isinstance(nxt.value.value, str):
                docs[node.targets[0].id] = inspect.cleandoc(nxt.value.value)
        return docs

    assert member_docs(classes["Grade"]) == {"fair": "Fair play", "foul": "A foul."}
    assert member_docs(classes["Rank"]) == {"low": "Low */ rank\n\nRank one"}


def test_generated_nested_types_and_relations_carry_labels(tmp_path):
    schema = tmp_path / "schema.prisma"
    schema.write_text("""
type Address {
  city String @label("City name")
  @@label("Postal address")
}
model Author {
  id Int @id
  home Address @label("Home address")
  books Book[] @label("Published books")
}
model Book {
  id Int @id
  author_id Int
  author Author @relation(fields: [author_id], references: [id]) @label("Written by")
}
""")
    _, stub = _native.generate_python(str(schema))
    classes = {n.name: n for n in ast.parse(stub).body if isinstance(n, ast.ClassDef)}
    address = classes["Address"]
    assert ast.get_docstring(address) == "Postal address"
    assert ast.get_docstring(next(n for n in address.body if isinstance(n, ast.FunctionDef) and n.name == "city")) == "City name"
    assert 'home: f.Nested[Address, _AddressRef]\n    """Home address"""' in stub
    assert 'books: f.HasMany[Book, _BookPath]\n    """Published books"""' in stub
    assert 'author: f.BelongsTo[Author, _AuthorPath]\n    """Written by"""' in stub
