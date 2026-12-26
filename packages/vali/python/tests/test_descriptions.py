"""The `///` lines of a schema in the generated module and in the JSON Schema."""

from __future__ import annotations

import ast
import inspect
from pathlib import Path

from conftest import Generate

SCHEMA = (Path(__file__).parents[2] / "js/test/schemas/descriptions.vali.prisma").read_text()

NOTE = 'A text with """ three quotes and */ the end of a comment.\nIt ends with a quote: "'
BACKSLASH = "It ends with a backslash \\"
CODE = "*/ export const x = 1; /* \\u0041 \\N{DASH}"
QUOTES = '""" */ \\'


def strings_after(body: list[ast.stmt]) -> dict[str, str]:
    """The string after each assignment, by the name that it assigns."""
    found = {}
    for before, node in zip(body, body[1:]):
        if isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant) and isinstance(before, (ast.Assign, ast.AnnAssign)):
            target = before.target if isinstance(before, ast.AnnAssign) else before.targets[0]
            assert isinstance(target, ast.Name)
            found[target.id] = str(node.value.value)
    return found


def test_a_hostile_description_stays_one_text(generate: Generate) -> None:
    module = generate(SCHEMA)
    defs = module.Note.json_schema()[0]["$defs"]
    assert defs["Note"]["description"] == NOTE
    assert defs["Note"]["properties"]["path"]["description"] == BACKSLASH
    assert defs["Note"]["properties"]["code"]["description"] == CODE
    assert defs["Color"]["description"] == BACKSLASH
    assert defs["Mood"]["description"] == QUOTES

    assert inspect.getdoc(module.Note) == NOTE
    assert inspect.getdoc(module.Color) == BACKSLASH
    assert module.__file__
    tree = ast.parse(Path(module.__file__).read_text())
    classes = {node.name: node for node in tree.body if isinstance(node, ast.ClassDef)}
    fields = strings_after(classes["Note"].body)
    assert (fields["path"], fields["code"], fields["quotes"]) == (BACKSLASH, CODE, '"""')
    assert strings_after(classes["Color"].body)["red"] == QUOTES
    assert strings_after(tree.body)["Mood"] == QUOTES
