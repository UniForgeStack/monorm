"""The cases that each language runs."""

from __future__ import annotations

import json
import re
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
from conftest import Generate
from hook_functions import Context

from vali import ValidationError

FILES = {path.stem: json.loads(path.read_text()) for path in sorted((Path(__file__).parents[2] / "cases").glob("*.json"))}


@pytest.mark.parametrize("name", FILES)
def test_each_case_gives_its_json_or_its_issues(generate: Generate, name: str) -> None:
    module = generate("\n".join(FILES[name]["schema"]) + "\n", hooks="hook_functions", settings=f"std = {{ exclude = {FILES[name].get('exclude', [])} }}")
    for case in FILES[name]["cases"]:
        target = module.__types__[case["type"]]
        context = Context(case.get("hooks", {}))
        options = {"mode": case.get("mode"), "shape_only": case.get("shapeOnly", False), "context": context}
        runs: list[Callable[[], Any]] = [lambda: target.parse_json(case["input"], **options)]
        if "python" not in case.get("onlyText", ()):
            runs.append(lambda: target.parse(json.loads(case["input"]), **options))
        for run in runs:
            context.ran.clear()
            found: dict[str, Any]
            try:
                found = {"output": target.dump_json(run()).decode()}
            except ValidationError as error:
                found = {"issues": [{"path": list(issue.path), "code": issue.code, "message": issue.message} for issue in error.issues]}
            assert found == {key: case[key] for key in ("output", "issues") if key in case}, case["name"]
            assert context.ran == case.get("ran", []), case["name"]
    for case in FILES[name].get("jsonSchemas", []):
        options = {"output": case.get("output", False), "openapi": case.get("openapi", False), "target": case.get("target", "draft-2020-12")}
        if "error" in case:
            with pytest.raises(ValueError, match=f"^{re.escape(case['error'])}$"):
                module.__types__[case["type"]].json_schema(**options)
            continue
        schema, gaps = module.__types__[case["type"]].json_schema(**options)
        assert schema == case["schema"], case["name"]
        if "gaps" in case:
            assert [[gap.type_name, gap.field, gap.rule, gap.reason] for gap in gaps] == case["gaps"], case["name"]
