"""The cases that each language runs."""

from __future__ import annotations

import json
from collections.abc import Callable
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
        options = {"mode": case.get("mode"), "shape_only": case.get("shapeOnly", False)}
        runs: list[Callable[[], Any]] = [lambda: target.parse_json(case["input"], **options)]
        if "python" not in case.get("onlyText", ()):
            runs.append(lambda: target.parse(json.loads(case["input"]), **options))
        for run in runs:
            found: dict[str, Any]
            try:
                found = {"output": target.dump_json(run()).decode()}
            except ValidationError as error:
                found = {"issues": [{"path": list(issue.path), "code": issue.code, "message": issue.message} for issue in error.issues]}
            assert found == {key: case[key] for key in ("output", "issues") if key in case}, case["name"]
