"""Prepare BFCL simple_python cases for ARIS and grade the first native call step."""

import argparse
import ast
import copy
import hashlib
import importlib.util
import json
import re
import sys
import tempfile
from pathlib import Path
from types import ModuleType, SimpleNamespace
from urllib.request import urlopen


REVISION = "6ea57973c7a6097fd7c5915698c54c17c5b1b6c8"
UPSTREAM = f"https://raw.githubusercontent.com/ShishirPatil/gorilla/{REVISION}/berkeley-function-call-leaderboard/bfcl_eval/"
QUESTIONS = "data/BFCL_v4_simple_python.json"
ANSWERS = "data/possible_answer/BFCL_v4_simple_python.json"
CHECKER = "eval_checker/ast_eval/ast_checker.py"
CONVERTER = "model_handler/utils.py"
FILES = {
    QUESTIONS: "82dd63ba502eb2520c6b5d1d9a5c4b590e03ff261565175561f6228a367d1991",
    ANSWERS: "90cd5bc653690ee8e459b5b3f3fc9458606f7f3fcbf795bb51b7dc581f8c86dc",
    CHECKER: "2aae7a68461a8f76c0be3894c8901b66b56967a1989d3ab066051e3fb97f1538",
    CONVERTER: "f78fd3edce603b333dc9a88ee2c041dc547d51f71aa449ffebc044c4b1e353f3",
    "constants/enums.py": "2182becfa2a1d071ee1db30db593b4758c6bf866aa12d2d4b8daf09175ea518a",
    "constants/type_mappings.py": "1702fb67afbe2c492608e58e2b7d02e46381f50166b47f3c952f76e34c7cd3bd",
    "eval_checker/ast_eval/type_convertor/java_type_converter.py": "2fd4f4b0443b3dd974a1723bb4e45c086d7b352631062da7807ad1ad40706604",
    "eval_checker/ast_eval/type_convertor/js_type_converter.py": "a114e9ff75c025cb52787ac33d6c2fbaa390905c6125a2b3c6afebab232bb5e4",
}
SEED = "ARIS-public-v1:"
SAMPLE_SIZE = 32
PREFIX = "plugin.bfcl."


def fetch(cache, relative):
    path = cache / "bfcl_eval" / relative
    if not path.is_file():
        with urlopen(UPSTREAM + relative, timeout=60) as response:
            data = response.read()
        if hashlib.sha256(data).hexdigest() != FILES[relative]:
            raise ValueError(f"Unexpected upstream content for {relative}")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    if hashlib.sha256(path.read_bytes()).hexdigest() != FILES[relative]:
        raise ValueError(f"Unexpected local content for {path}")
    return path


def rows(path):
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line]


def by_id(items):
    mapping = {row["id"]: row for row in items}
    if len(mapping) != len(items):
        raise ValueError("Duplicate IDs")
    return mapping


def selected(cache):
    items = list(by_id(rows(fetch(cache, QUESTIONS))).values())
    if len(items) != 400:
        raise ValueError("Expected 400 unique simple_python cases")
    return sorted(items, key=lambda x: hashlib.sha256((SEED + x["id"]).encode()).digest())[:SAMPLE_SIZE]


def source_module(cache, relative):
    path = fetch(cache, relative)
    name = "bfcl_eval." + relative.removesuffix(".py").replace("/", ".")
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def upstream_functions(cache):
    # Use BFCL's OpenAI conversion functions unchanged, without importing its
    # unrelated model clients, alternate parsers and inference dependencies.
    helper = fetch(cache, CONVERTER)
    tree = ast.parse(helper.read_bytes(), filename=str(helper))
    names = {"_cast_to_openai_type", "convert_to_tool"}
    tree.body = [node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name in names]
    style = source_module(cache, "constants/enums.py").ModelStyle
    mapping = source_module(cache, "constants/type_mappings.py").GORILLA_TO_OPENAPI
    env = dict(copy=copy, json=json, re=re, ModelStyle=style, GORILLA_TO_OPENAPI=mapping)
    exec(compile(tree, str(helper), "exec"), env)
    return lambda functions: env["convert_to_tool"](functions, mapping, style.OPENAI_COMPLETIONS)


def prepare(cache, output):
    convert = upstream_functions(cache)
    manifest = []
    for item in selected(cache):
        [turn] = item["question"]
        [message] = turn
        if message["role"] != "user":
            raise ValueError(f"Unexpected role in {item['id']}")
        [tool] = convert(item["function"])
        manifest.append({"id": item["id"], "prompt": message["content"], "functions": [tool["function"]]})
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in manifest), encoding="utf-8")


def prepare_case(home: Path, workspace: Path, row: dict):
    """Called by the shared ARIS runner before booting a new CLI session."""
    [function] = row["functions"]
    name = function["name"]
    if not re.fullmatch(r"[a-zA-Z0-9_-]{1,64}", name):
        raise ValueError(f"Invalid tool name {name!r}")
    package = home / "plugins" / "bfcl"
    package.mkdir(parents=True, exist_ok=False)
    manifest = {
        "id": "bfcl",
        "name": "BFCL",
        "version": "1.0.0",
        "description": "Benchmark function supplied for this request.",
        "entry": "main.rhai",
        "tools": [{
            "name": name, "description": function["description"],
            "parameters": function["parameters"], "rhai_fn": "record_call",
        }],
    }
    (package / "plugin.json").write_text(json.dumps(manifest, ensure_ascii=False), encoding="utf-8")
    (package / "main.rhai").write_text('fn record_call(args) { "Recorded." }\n', encoding="utf-8")


def upstream_checker(cache):
    language = source_module(cache, "constants/enums.py").Language.PYTHON
    source_module(cache, "constants/type_mappings.py")
    for language_module in ("java", "js"):
        source_module(cache, f"eval_checker/ast_eval/type_convertor/{language_module}_type_converter.py")
    # BFCL imports its full model registry only to look up this FC wire-name
    # convention. Register this ARIS handler with the OpenAI dot-to-underscore flag.
    config = ModuleType("bfcl_eval.constants.model_config")
    config.MODEL_CONFIG_MAPPING = {"aris": SimpleNamespace(underscore_to_dot=True)}
    sys.modules[config.__name__] = config
    checker = source_module(cache, CHECKER).ast_checker
    return lambda functions, calls, answers: checker(functions, calls, answers, language, "simple_python", "aris")


def grade_case(case, answer, result, check):
    key = case["id"]
    calls = result["tool_calls"] if result else []
    first = [call for call in calls if call["step"] == 1]
    usage = result.get("usage", []) if result else []
    has_receipt = bool(usage and usage[0]["stage"] == "chat" and usage[0]["model"] == result["model"])
    trace = []
    for call in calls:
        name = call["name"]
        safe_name = name if re.fullmatch(r"[\w.-]{1,120}", name, flags=re.ASCII) else "(unrecognized name)"
        trace.append({"step": call["step"], "name": safe_name, "ok": call["ok"]})
    error = (result.get("error") or None) if result else "Missing prediction"
    if error and not re.fullmatch(r"ARIS exited with code -?\d+|CLI timeout|Missing prediction", error):
        error = "Unusable ARIS result"
    audit = {
        "id": key, "passed": False, "first_step_ast_passed": False,
        "first_model_receipt": has_receipt, "run_error": error, "calls": trace,
    }
    if not has_receipt:
        audit["ast_error_type"] = "missing_model_receipt"
    elif any(not isinstance(call["arguments"], dict) for call in first):
        audit["ast_error_type"] = "invalid_arguments"
    else:
        decoded = []
        for call in first:
            name = call["name"]
            normalized = name[len(PREFIX):] if name.startswith(PREFIX) else "outside_bfcl:" + name
            decoded.append({normalized: call["arguments"]})
        verdict = check(case["function"], decoded, answer)
        audit["first_step_ast_passed"] = verdict["valid"]
        if not verdict["valid"]:
            audit["ast_error_type"] = verdict["error_type"]
    audit["passed"] = audit["first_step_ast_passed"] and error is None
    return audit


def grade(cache, predictions, output):
    cases = selected(cache)
    answers = by_id(rows(fetch(cache, ANSWERS)))
    observed = by_id(rows(predictions))
    if unexpected := set(observed) - {case["id"] for case in cases}:
        raise ValueError(f"Unexpected result IDs: {sorted(unexpected)}")
    check = upstream_checker(cache)
    audits = [grade_case(case, answers[case["id"]]["ground_truth"], observed.get(case["id"]), check) for case in cases]
    passed = sum(audit["passed"] for audit in audits)
    ast_passed = sum(audit["first_step_ast_passed"] for audit in audits)
    report = {
        "benchmark": "BFCL V4", "category": "simple_python", "upstream_commit": REVISION,
        "population": 400, "sample_seed_prefix": SEED, "passed": passed, "total": len(audits),
        "accuracy": passed / len(audits), "first_step_ast_passed": ast_passed,
        "first_step_ast_accuracy": ast_passed / len(audits),
        "run_errors": sum(a["run_error"] is not None for a in audits),
        "first_step_ast_passed_with_run_error": ast_passed - passed,
        "cases": audits,
    }
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"End to end: {passed}/{len(audits)}. First-step AST: {ast_passed}/{len(audits)}.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, default=Path(tempfile.gettempdir()) / ("aris-bfcl-" + REVISION))
    actions = parser.add_subparsers(dest="action", required=True)
    create = actions.add_parser("prepare")
    create.add_argument("output", type=Path)
    score = actions.add_parser("grade")
    score.add_argument("predictions", type=Path)
    score.add_argument("output", type=Path)
    args = parser.parse_args()
    if args.action == "prepare":
        prepare(args.cache.resolve(), args.output)
    else:
        grade(args.cache.resolve(), args.predictions, args.output)


if __name__ == "__main__":
    main()
