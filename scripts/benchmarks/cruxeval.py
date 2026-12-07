"""Prepare the pinned CRUXEval-O slice or score ARIS's one answer per case.

python scripts/benchmarks/cruxeval.py prepare --output PROMPTS.jsonl
python scripts/benchmarks/cruxeval.py score --answers ANSWERS.jsonl --output REPORT.json
"""

import argparse
import ast
import hashlib
import json
from pathlib import Path
import tempfile
from urllib.request import urlopen


REVISION = "190faf16d175b5847b0af05d937872b1fb395942"
UPSTREAM = f"https://raw.githubusercontent.com/facebookresearch/cruxeval/{REVISION}"
HASHES = {
    "data/cruxeval.jsonl": "8368b81047dc5014e4caf5a2f97604eff7644e0ecd7415e3ceeb184bbc2e0c96",
    "prompts.py": "8e5378163b70897fcce63035f520ac35b8de333c96ee32029c83a472b17c1fca",
}
SEED = "ARIS-public-v1:"
COUNT = 32
ARCHIVE_REVISION = "bbca8150320397859dbb3c359fbb6a885b1d9a3f"
ARCHIVE_FILE = "evaluation_results/claude-3-opus-20240229_temp0.2_output.json"
ARCHIVE_URL = f"https://raw.githubusercontent.com/crux-eval/crux-eval.github.io/{ARCHIVE_REVISION}"
ARCHIVE_DIGEST = "97179b5241117acc346986cdb7af86eb818b2458c24e0e542cdbedef97eb88d0"


def load_source(cache, name, *, base=UPSTREAM, digest=None):
    path = cache / name
    digest = digest or HASHES[name]
    if path.is_file():
        data = path.read_bytes()
        if hashlib.sha256(data).hexdigest() == digest:
            return data.decode("utf-8")
    with urlopen(f"{base}/{name}", timeout=60) as response:
        data = response.read()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"SHA-256 mismatch for {name}")
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as temp:
        temp.write(data)
    Path(temp.name).replace(path)
    return data.decode("utf-8")


def load_problems(cache):
    rows = [json.loads(line) for line in load_source(cache, "data/cruxeval.jsonl").splitlines()]
    if len(rows) != 800 or {r["id"] for r in rows} != {f"sample_{i}" for i in range(800)}:
        raise ValueError("Unexpected upstream problem IDs")
    rows.sort(key=lambda row: hashlib.sha256((SEED + row["id"]).encode("utf-8")).digest())
    return rows[:COUNT]


def load_prompt_template(cache):
    # The pinned source is a two-shot f-string with only {code} and {input}.
    # Preserve its exact whitespace, including the final newline.
    source = load_source(cache, "prompts.py")
    function = source.split("def make_direct_output_prompt(s):", 1)[1]
    return function.split('return f"""', 1)[1].split('"""', 1)[0]


def prepare(problems, template):
    for row in problems:
        prompt = template.format(code=row["code"], input=row["input"])
        yield {"id": row["id"], "prompt": prompt}


def manifest(problems, template):
    return "".join(json.dumps(r, ensure_ascii=False) + "\n" for r in prepare(problems, template))


def judge(problem, answer):
    # openai_run.py uses the closing tag as a stop sequence.
    generation = answer.partition("[/ANSWER]")[0]
    # Match openai_prompt.extract_answer_direct_output, including split()[1].
    literal = (generation.split("==")[1] if "==" in generation else generation).strip()
    if f"f({problem['input']})" in literal:
        return literal, "upstream_self_call"
    # Upstream asserts <gold> == <prediction> with Python operator precedence.
    # Parse exactly that statement but evaluate only the two literal operands.
    try:
        statements = ast.parse(f"assert {problem['output']} == {literal}").body
    except (SyntaxError, ValueError, RecursionError):
        return literal, "invalid_syntax"
    if len(statements) != 1 or not isinstance(statements[0], ast.Assert):
        return literal, "unsupported_expression"
    assertion = statements[0]
    test = assertion.test
    if (assertion.msg is not None or not isinstance(test, ast.Compare)
            or len(test.ops) != 1 or not isinstance(test.ops[0], ast.Eq)):
        return literal, "unsupported_expression"
    try:
        correct = ast.literal_eval(test.left) == ast.literal_eval(test.comparators[0])
    except (TypeError, ValueError, RecursionError):
        return literal, "unsupported_expression"
    return literal, "correct" if correct else "wrong_value"


def score(problems, template, answers):
    predictions = {answer["id"]: answer for answer in answers}
    if len(answers) != len(predictions) or predictions.keys() != {p["id"] for p in problems}:
        raise ValueError("Expected exactly one prediction for each selected ID")
    cases = []
    for problem, prompted in zip(problems, prepare(problems, template), strict=True):
        output = predictions[problem["id"]]
        answer = output["answer"]
        error = output["error"]
        literal, verdict = ("", "runner_error") if error else judge(problem, answer)
        cases.append({
            "id": problem["id"],
            "prompt_sha256": hashlib.sha256(prompted["prompt"].encode("utf-8")).hexdigest(),
            "answer": answer,
            "extracted": literal,
            "verdict": verdict,
            "correct": verdict == "correct",
            **{k: output[k] for k in ("model", "error", "elapsed_s", "usage", "tool_calls")},
        })
    successes = sum(c["correct"] for c in cases)
    return {
        "benchmark": "CRUXEval-O",
        "protocol": "ARIS, upstream direct user prompt, one answer per selected problem",
        "protocol_notes": [
            "Uses the original two-shot make_direct_output_prompt text with ARIS system instructions and its closed-book workspace rule.",
            "Each case starts a fresh ARIS session. The upstream chat script uses a Python-expert system prompt, a 100-token direct-answer budget and 10 samples.",
            "The upstream [/ANSWER] stop sequence is applied to the saved final text before its direct-output extraction rule.",
        ],
        "scoring": [
            "Upstream compares the supplied reference output and the extracted generation using Python equality and skips predictions containing the original function call.",
            "This evaluator parses that same assertion and uses ast.literal_eval on both operands. Invalid syntax, expressions outside its literal grammar, extra statements and extracted answers longer than 4096 characters score zero.",
            "For literal operands the equality result is identical to the upstream assertion. The case verdict records any use of the restricted fallback.",
        ],
        "upstream": f"https://github.com/facebookresearch/cruxeval/tree/{REVISION}",
        "upstream_revision": REVISION,
        "upstream_sha256": HASHES,
        "population": 800,
        "selection": f"First {COUNT} IDs by ascending SHA-256 of UTF-8 '{SEED}' + official ID",
        "correct": successes,
        "total": len(cases),
        "pass_at_1_percent": 100 * successes / len(cases),
        "cases": cases,
    }


def check_archived_labels(cache, problems):
    """Check the restricted scorer against an independently published set of booleans."""
    archived = json.loads(load_source(cache, ARCHIVE_FILE, base=ARCHIVE_URL, digest=ARCHIVE_DIGEST))
    agrees = 0
    passed = 0
    for problem in problems:
        id_ = problem["id"]
        label, = archived["raw_scored_generations"][id_]
        extracted, = archived["raw_generations"][id_]
        if type(label) is not bool:
            raise ValueError(f"Expected a published boolean for {id_}")
        passed += label
        # The archive already contains extracted answers. For these cases the
        # direct-answer extraction is idempotent, as checked here.
        literal, verdict = judge(problem, extracted)
        if literal != extracted.strip():
            raise ValueError(f"Archive does not contain the expected literal format for {id_}")
        agrees += (verdict == "correct") == label
    return {"source": f"{ARCHIVE_URL}/{ARCHIVE_FILE}", "sha256": ARCHIVE_DIGEST,
            "official_correct": passed, "our_labels_matching_official": agrees, "total": len(problems)}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    default_cache = Path(tempfile.gettempdir()) / "aris-public-bench" / f"cruxeval-{REVISION[:8]}"
    parser.add_argument("--cache", type=Path, default=default_cache)
    commands = parser.add_subparsers(dest="command", required=True)
    prep = commands.add_parser("prepare")
    prep.add_argument("--output", required=True, type=Path)
    grading = commands.add_parser("score")
    grading.add_argument("--answers", required=True, type=Path)
    grading.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    problems = load_problems(args.cache)
    template = load_prompt_template(args.cache)
    if args.command == "prepare":
        text = manifest(problems, template)
    else:
        answers = [json.loads(line) for line in args.answers.read_text(encoding="utf-8").splitlines()]
        meta = json.loads(args.answers.with_suffix(".meta.json").read_text(encoding="utf-8"))
        prompt_hash = hashlib.sha256(manifest(problems, template).encode("utf-8")).hexdigest()
        if meta["manifest_sha256"] != prompt_hash or meta["cases"] != len(problems):
            raise ValueError("Runner manifest does not match the pinned CRUXEval-O slice")
        result = score(problems, template, answers)
        result["run"] = meta
        result["scorer_check"] = check_archived_labels(args.cache, problems)
        text = json.dumps(result, ensure_ascii=False, indent=2) + "\n"
        print(f"CRUXEval-O pass@1: {result['correct']}/{result['total']} ({result['pass_at_1_percent']:.3f}%)")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
