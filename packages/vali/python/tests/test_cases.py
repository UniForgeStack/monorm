"""The cases that each language runs."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from conftest import Generate

from vali import ValidationError

FILES = {path.stem: json.loads(path.read_text()) for path in sorted((Path(__file__).parents[2] / "cases").glob("*.json"))}


@pytest.mark.parametrize("name", FILES)
def test_each_case_gives_its_json_or_its_issues(generate: Generate, name: str) -> None:
    module = generate("\n".join(FILES[name]["schema"]) + "\n")
    for case in FILES[name]["cases"]:
        target = module.__types__[case["type"]]
        found: dict[str, Any]
        try:
            value = target.parse_json(case["input"], mode=case.get("mode"), shape_only=case.get("shapeOnly", False))
            found = {"output": target.dump_json(value).decode()}
        except ValidationError as error:
            found = {"issues": [{"path": list(issue.path), "code": issue.code, "message": issue.message} for issue in error.issues]}
        assert found == {key: case[key] for key in ("output", "issues") if key in case}, case["name"]
