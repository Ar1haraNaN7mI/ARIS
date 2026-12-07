# /// script
# requires-python = ">=3.10"
# dependencies = ["absl-py==2.3.1", "immutabledict==4.2.2", "langdetect==1.0.9", "nltk==3.9.2"]
# ///
"""Prepare the public IFEval sample, or score completed ARIS predictions with Google's evaluator."""

import argparse
from collections import Counter
from hashlib import sha256
from importlib.metadata import version
import json
import os
from pathlib import Path
import platform
import random
import sys
import tempfile
from urllib.request import urlopen
from zipfile import ZipFile


REV = "e6890f85757dd84e27ca6df2dd30651dafad28e0"
PREFIX = "ARIS-public-v1:"
PROJECT = "instruction_following_eval"
GOOGLE = f"https://raw.githubusercontent.com/google-research/google-research/{REV}"
INPUT = f"{PROJECT}/data/input_data.jsonl"
BASELINE = f"{PROJECT}/data/input_response_data_gpt4_20231107_145030.jsonl"
HASHES = {
    INPUT: "67ffeee0fcb87c317c5b08a2de85557b4a7e96ada6178aa645b4954fe4b53d49",
    BASELINE: "0cff1d1469b774e80296bee20ca696894df35f3c6d6539f2c886d67c07599dcb",
    "LICENSE": "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
    f"{PROJECT}/evaluation_lib.py": "35decc06000718487f44d7deafa6d3f48a8ec0886281edf40162c0265b7d248c",
    f"{PROJECT}/instructions.py": "60e086f5342a03ce8e18b64bbcccf86308f523c08aa826707a562150a52f3edf",
    f"{PROJECT}/instructions_registry.py": "ec92d72c264f6d906978613085db262356174300370a3fffe6fefd5969ce9cfc",
    f"{PROJECT}/instructions_util.py": "a73797261eee5bf447e279d82a2b700b1bdd3cb1193412dbab1270a85832bc6b",
}
PUNKT_REV = "4f15a3d89eefe9748ec1c05be495d91289197155"
PUNKT_HASH = "e57f64187974277726a3417ca6f181ec5403676c717672eef6a748a7b20e0106"


def download(path, url, digest):
    if path.exists() and sha256(path.read_bytes()).hexdigest() == digest:
        return
    with urlopen(url, timeout=60) as stream:
        payload = stream.read()
    if sha256(payload).hexdigest() != digest:
        raise ValueError(f"Unexpected SHA-256 for {url}")
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as temp:
        temp.write(payload)
    Path(temp.name).replace(path)


def read_rows(path):
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def sample(root):
    download(root / INPUT, f"{GOOGLE}/{INPUT}", HASHES[INPUT])
    rows = read_rows(root / INPUT)
    return sorted(rows, key=lambda row: sha256((PREFIX + str(row["key"])).encode("utf-8")).digest())[:32]


def manifest(rows):
    return "".join(json.dumps({"id": str(row["key"]), "prompt": row["prompt"]}) + "\n" for row in rows)


def prepare(rows, path):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as stream:
        stream.write(manifest(rows))
    print(f"Prepared {len(rows)} prompts at {path}")


def prepare_scorer(root):
    for name, digest in HASHES.items():
        download(root / name, f"{GOOGLE}/{name}", digest)
    archive = root / "punkt_tab.zip"
    download(archive, f"https://raw.githubusercontent.com/nltk/nltk_data/{PUNKT_REV}/packages/tokenizers/punkt_tab.zip", PUNKT_HASH)
    tokenizers = root / "nltk_data" / "tokenizers"
    with ZipFile(archive) as bundle:
        for name in ("abbrev_types.txt", "collocations.tab", "ortho_context.tab", "sent_starters.txt"):
            bundle.extract(f"punkt_tab/english/{name}", tokenizers)

    import nltk
    from langdetect import DetectorFactory

    nltk.data.path[:] = [str(tokenizers.parent)]
    random.seed(0)
    DetectorFactory.seed = 0
    sys.path.insert(0, str(root))
    from instruction_following_eval import evaluation_lib

    return evaluation_lib


def strict_result(evaluator, row, answer):
    output = evaluator.test_instruction_following_strict(evaluator.InputExample(**row), {row["prompt"]: answer})
    return {"all": output.follow_all_instructions, "checks": output.follow_instruction_list}


def counts(cases, system):
    passed = sum(case[system]["all"] for case in cases)
    checks = [flag for case in cases for flag in case[system]["checks"]]
    return {
        "prompt_strict": {"passed": passed, "total": len(cases), "accuracy": passed / len(cases)},
        "instruction_strict": {"passed": sum(checks), "total": len(checks), "accuracy": sum(checks) / len(checks)},
    }


def score(root, rows, predictions):
    items = read_rows(predictions)
    lookup = {item["id"]: item for item in items}
    if len(lookup) != len(items) or set(lookup) != {str(row["key"]) for row in rows}:
        raise ValueError("Predictions must cover each of the 32 selected IDs exactly once")
    evaluator = prepare_scorer(root)
    metadata = {}
    meta_path = predictions.with_suffix(".meta.json")
    if meta_path.is_file():
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        if meta["manifest_sha256"] != sha256(manifest(rows).encode("utf-8")).hexdigest():
            raise ValueError("Runner manifest does not match the selected IFEval prompts")
        fields = ("started_at", "model", "gateway", "binary_sha256", "manifest_sha256", "config_sha256",
                  "cases", "jobs", "timeout_s", "native_bfcl")
        metadata = {key: meta[key] for key in fields}
    baseline = {item["prompt"]: item["response"] for item in read_rows(root / BASELINE)}
    cases = []
    for row in rows:
        item = lookup[str(row["key"])]
        status = "runner_error" if item["error"] else "answered"
        answer = "" if item["error"] else item["answer"]
        if status == "answered" and not answer.strip():
            status = "empty"
        cases.append({
            "id": item["id"],
            "instruction_ids": row["instruction_id_list"],
            "status": status,
            "aris": strict_result(evaluator, row, answer),
            "archived_gpt4": strict_result(evaluator, row, baseline[row["prompt"]]),
        })

    return {
        "benchmark": "IFEval",
        "revision": REV,
        "dataset_sha256": HASHES[INPUT],
        "sample": {"population": 541, "count": len(rows), "sort": f"SHA256(UTF8('{PREFIX}' + str(key))) ascending"},
        "grader": {
            "function": "instruction_following_eval.evaluation_lib.test_instruction_following_strict",
            "python": platform.python_version(),
            "packages": {name: version(name) for name in ("absl-py", "immutabledict", "langdetect", "nltk")},
            "random_seed": 0,
            "punkt_tab_sha256": PUNKT_HASH,
        },
        "models_reported_by_runner": dict(Counter(item["model"] for item in items if item.get("model"))),
        "run": metadata,
        "inference_status": dict(Counter(case["status"] for case in cases)),
        "aris": counts(cases, "aris"),
        "archived_gpt4": {"source": f"{GOOGLE}/{BASELINE}", "sha256": HASHES[BASELINE], **counts(cases, "archived_gpt4")},
        "cases": cases,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    cache_base = Path(os.environ.get("LOCALAPPDATA") or os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    parser.add_argument("--cache", type=Path, default=cache_base / "aris-benchmarks" / "ifeval")
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("prepare").add_argument("--output", type=Path, help="Defaults to tasks.jsonl in the external cache")
    grader = sub.add_parser("score")
    grader.add_argument("--predictions", type=Path, required=True)
    grader.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    root = args.cache.resolve() / REV
    rows = sample(root)
    if args.action == "prepare":
        prepare(rows, args.output or args.cache / "tasks.jsonl")
        return
    report = score(root, rows, args.predictions)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"aris": report["aris"], "archived_gpt4": counts(report["cases"], "archived_gpt4")}, indent=2))


if __name__ == "__main__":
    main()
