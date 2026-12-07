"""Replay a 128-row ledger through ARIS and gate on provider-reported cache reads.

    python scripts/benchmark_prompt_cache.py
    python scripts/benchmark_prompt_cache.py --live --model gpt-6.2-sol --output cache.json
    python scripts/benchmark_prompt_cache.py --live --disable-learning --gate followups

The default is an offline workload and scoring check. Live runs require KEI_API_KEY
in the environment and execute two independent six-turn sessions per model. The
default gate includes first turns and background reviewer receipts. The comparison
switch --disable-learning disables learning, memory generation and memory injection.
"""

import argparse
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time


ROWS = (127, 89, 6, 102, 49, 30)
WORKLOAD_SHA256 = "083407997a6c7c4a0f892acfa8cf1dcd47478b7be03f4e55e3d31e34cda898da"
GATEWAY = "https://kei-code.com/v1"


def workload():
    ledger = "\n".join(
        f"Campaign MK{i:03}: segment {i%9:02}, paid orders {10+i%37}, region {i%4}, campaign owner group {i%5}."
        for i in range(128)
    )
    return [
        f"这是一份合成运营台账，供本会话连续核对。请只根据台账答题，用中文回答，不调用工具。\n{ledger}\nMK127 的 paid orders 是多少？",
        "沿用刚才的台账，告诉我 MK089 的 paid orders。只需回答笔数。",
        "同一份台账中 MK006 的 paid orders 是多少？只回答笔数。",
        *[f"继续查上面的台账，MK{i:03} 的 paid orders 是多少？只回答笔数。" for i in ROWS[3:]],
    ]


def correct_answer(answer, row):
    # Accept a bare count or a positive, row-specific statement such as
    # “MK127 的已支付订单数是 26 单。” Reject competing counts and negations.
    compact = re.sub(r"[\s*`]", "", answer)
    return bool(re.fullmatch(
        rf"(?:根据台账[，,])?(?:MK{row:03}(?:的)?)?"
        r"(?:paidorders|(?:已支付|已付款|付费|支付)?订单(?:笔数|数量|数)?)?"
        rf"(?:是|为|有|共计|共)?[：:]?{10+row%37}(?:笔|单)?[。.]?", compact, re.I
    ))


def measured(receipt):
    total, read = receipt.get("input_tokens"), receipt.get("cache_read_tokens")
    return type(total) is int and type(read) is int and 0 <= read <= total and total > 0


def receipt_totals(receipts):
    known = [r for r in receipts if measured(r)]
    total = sum(r["input_tokens"] for r in known)
    read = sum(r["cache_read_tokens"] for r in known)
    complete = len(known) == len(receipts)
    return dict(requests=len(receipts), measured_requests=len(known),
                measured_input_tokens=total, measured_cache_read_tokens=read,
                measured_uncached_input_tokens=total - read,
                hit_rate=read / total if complete and total else None)


def summarize(turns):
    turns = list(turns)
    stats = receipt_totals([r for t in turns for r in t["receipts"]])
    if any(not t["receipts"] for t in turns):
        stats["hit_rate"] = None
    return stats


def check_review(reports, session_id, receipts, expect_review):
    """Match this CLI turn's new, durable chat report to an actual model receipt."""
    calls = [r for r in receipts if r["stage"] == "reviewer"]
    if not expect_review:
        if reports or calls:
            raise ValueError("Unexpected review during foreground-only comparison")
        return None
    if len(reports) != 1:
        raise ValueError(f"Expected one new chat review, found {len(reports)}")
    review = reports[0]
    if not session_id or review.get("session_id") != session_id:
        raise ValueError("Unexpected session on chat review")
    model = review.get("model")
    if (review.get("status") != "completed" or review.get("model_note")
            or not model or not (review.get("summary") or "").strip()):
        raise ValueError("Missing completed model review")
    # Each turn runs in its own CLI process in an isolated workspace. A sole reviewer
    # receipt can name the provider's resolved model while the report names its alias.
    matches = calls if len(calls) == 1 else [r for r in calls if r.get("model") == model]
    if len(matches) != 1 or not measured(matches[0]) or not matches[0].get("model"):
        raise ValueError("Missing or ambiguous reviewer usage for the completed report")
    elapsed = (datetime.fromisoformat(review["finished_at"])
               - datetime.fromisoformat(review["completed_at"])).total_seconds()
    if elapsed < 0:
        raise ValueError("Review finished before the turn ended")
    return dict(id=review["id"], model=model, provider_model=matches[0]["model"],
                turn_end_to_review_s=round(elapsed, 3))


def sample(binary, model, directory, questions, args):
    home, workspace = directory / "home", directory / "workspace"
    home.mkdir(parents=True)
    workspace.mkdir()
    settings = "security_research_mode = false\ncomputer_enabled = false\n"
    if args.disable_learning:
        settings += "memory_generate = false\nmemory_inject = false\n"
    (home / "settings.toml").write_text(settings, encoding="utf-8")
    template = (Path(__file__).resolve().parents[1] / "config/default.toml").read_text(encoding="utf-8-sig")
    config, count = re.subn(r"(?m)^max_tokens\s*=\s*\d+\s*$", "max_tokens = 512", template, count=1)
    if count != 1:
        raise ValueError("The benchmark could not configure the output token budget")
    if args.disable_learning:
        config, count = re.subn(r"(\[learn\]\s*enabled\s*=\s*)true\b", r"\g<1>false", config)
        if count != 1:
            raise ValueError("The benchmark could not configure learning")
    cfg = directory / "config.toml"
    cfg.write_text(config, encoding="utf-8")
    env = {k: v for k, v in os.environ.items() if not k.startswith(("ARIS_", "KEI_", "OPENAI_", "DEEPSEEK_"))}
    env.update(ARIS_HOME=str(home), KEI_API_KEY=os.environ["KEI_API_KEY"], KEI_BASE_URL=GATEWAY, ARIS_MODEL=model)
    cli = [binary, "--config", str(cfg), "--workspace", str(workspace), "--sandbox", "read-only", "--ask-for-approval", "never"]
    turns = []
    session_id, offset = None, 0
    review_dir = workspace / ".aris/workflow-reviews"
    seen_reports = set()
    for n, (row, prompt) in enumerate(zip(ROWS, questions), 1):
        answer_file = directory / f"answer-{n}.txt"
        command = ["exec"] if n == 1 else ["exec-resume", "--last"]
        turn = dict(turn=n, expected=10 + row % 37, correct=False, receipts=[])
        turns.append(turn)
        start = time.monotonic()
        try:
            result = subprocess.run(cli + command + [prompt, "--last-message-file", str(answer_file)],
                                    cwd=workspace, env=env, timeout=args.timeout, stdout=subprocess.DEVNULL,
                                    stderr=subprocess.DEVNULL)
            if result.returncode:
                turn["error"] = f"ARIS exited with code {result.returncode}"
            if answer_file.is_file():
                turn["answer"] = answer_file.read_text(encoding="utf-8-sig").strip()
                turn["correct"] = correct_answer(turn["answer"], row)
            with (home / "events/events.jsonl").open("rb") as log:
                log.seek(offset)
                for line in log:
                    event = json.loads(line)
                    if event["event_type"] == "model.usage":
                        payload = event["payload"]
                        turn["receipts"].append(dict(payload["usage"], stage=payload["stage"]))
                        if not session_id:
                            session_id = payload.get("session_id")
                        if not session_id or session_id != payload.get("session_id"):
                            turn["error"] = "Unexpected session ID on usage receipt"
                offset = log.tell()
            chat = [r for r in turn["receipts"] if r["stage"] == "chat"]
            if not chat or any(r.get("model") != model for r in chat):
                turn.setdefault("error", "Missing or unexpected foreground model on usage receipt")
            if args.disable_learning and len(chat) != len(turn["receipts"]):
                turn.setdefault("error", "Unexpected background call during foreground-only comparison")
            report_paths = set(review_dir.glob("*/result.json"))
            reports = [json.loads(path.read_text(encoding="utf-8")) for path in report_paths - seen_reports]
            seen_reports = report_paths
            try:
                turn["review"] = check_review([r for r in reports if r.get("subject_kind") == "chat"],
                                              session_id, turn["receipts"], not args.disable_learning)
            except ValueError as exc:
                turn.setdefault("error", str(exc))
        except subprocess.TimeoutExpired:
            turn["error"] = "ARIS exceeded the per-turn timeout"
        except (OSError, KeyError, ValueError) as exc:
            turn["error"] = f"Could not read CLI result ({type(exc).__name__})"
        turn["elapsed_s"] = round(time.monotonic() - start, 3)
        if "error" in turn:
            break
    return dict(session_id=session_id, turns=turns, all=summarize(turns), followups=summarize(turns[1:]))


def gate(samples, scope, threshold):
    turns = [t for s in samples for t in s["turns"]]
    scopes = dict(all=summarize(turns), followups=summarize(t for t in turns if t["turn"] > 1))
    complete = (len(samples) == 2 and len({s["session_id"] for s in samples}) == 2
                and all(s["session_id"] and len(s["turns"]) == len(ROWS) for s in samples)
                and all(t["correct"] and not t.get("error") and t["receipts"] for t in turns)
                and scopes["all"]["hit_rate"] is not None)
    rate = scopes[scope]["hit_rate"]
    stages = {}
    for turn in turns:
        for receipt in turn["receipts"]:
            stages.setdefault(receipt["stage"], []).append(receipt)
    by_stage = {stage: receipt_totals(receipts) for stage, receipts in stages.items()}
    return dict(**scopes, by_stage=by_stage, complete=complete,
                passed=bool(complete and rate is not None and rate >= threshold))


def offline_check(questions):
    digest = hashlib.sha256(json.dumps(questions, ensure_ascii=False).encode()).hexdigest()
    sessions = []
    for session in range(2):
        turns = []
        for i, row in enumerate(ROWS, 1):
            receipt = dict(stage="chat", input_tokens=100, cache_read_tokens=90 if i > 1 else 0)
            turns.append(dict(turn=i, correct=correct_answer(f"{10 + row % 37} 笔", row), receipts=[receipt]))
        sessions.append(dict(session_id=str(session), turns=turns))
    if (digest != WORKLOAD_SHA256 or gate(sessions, "all", 0.9)["passed"]
            or not gate(sessions, "followups", 0.9)["passed"] or correct_answer("不是 26 单", 127)):
        raise ValueError("Offline workload or scoring invariant failed")
    del sessions[0]["turns"][0]["receipts"][0]["cache_read_tokens"]
    if gate(sessions, "followups", 0.9)["passed"]:
        raise ValueError("Missing usage must invalidate the gate")
    report = dict(id="job", session_id="session", status="completed", model="review-model",
                  summary="复核完成", completed_at="2026-01-01T00:00:00Z", finished_at="2026-01-01T00:00:01Z")
    receipt = dict(stage="reviewer", model="review-model", input_tokens=80, cache_read_tokens=0)
    if check_review([report], "session", [receipt], True)["turn_end_to_review_s"] != 1:
        raise ValueError("Incorrect turn-end to review duration")
    resolved = check_review([report], "session", [dict(receipt, model="resolved-model")], True)
    if resolved["model"] != "review-model" or resolved["provider_model"] != "resolved-model":
        raise ValueError("Review model alias lost")
    for reports, calls in [([], [receipt]), ([report], []), ([dict(report, model_note="fallback")], [receipt])]:
        try:
            check_review(reports, "session", calls, True)
        except ValueError:
            continue
        raise ValueError("Missing or fallback review must invalidate the model comparison")
    return digest


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--live", action="store_true", help="allow billable calls to KEI")
    parser.add_argument("--model", action="append", metavar="ID", help="repeat for each model; default: GPT-6.2 Sol and Astra")
    parser.add_argument("--binary", default="aris", help="ARIS CLI executable (default: aris on PATH)")
    parser.add_argument("--gate", choices=["all", "followups"], default="all")
    parser.add_argument("--threshold", type=float, default=90, metavar="PERCENT")
    parser.add_argument("--timeout", type=int, default=320, metavar="SECONDS", help="per CLI turn")
    parser.add_argument("--disable-learning", action="store_true", help="match the original foreground-only comparison")
    parser.add_argument("--output", type=Path, help="write JSON report to this file (default: stdout)")
    args = parser.parse_args()
    if not 0 <= args.threshold <= 100 or args.timeout <= 0:
        parser.error("threshold must be between 0 and 100; timeout must be positive")
    questions = workload()
    digest = offline_check(questions)
    models = list(dict.fromkeys(args.model or ["gpt-6.2-sol", "gpt-6.2-astra"]))
    report = dict(mode="live" if args.live else "offline", workload_sha256=digest, rows=128,
                  questions_per_session=len(questions), sessions_per_model=2, models=models,
                  learning_disabled=args.disable_learning, threshold_percent=args.threshold, gate=args.gate)
    if args.live:
        binary = shutil.which(args.binary)
        if not binary or not os.environ.get("KEI_API_KEY", "").strip():
            parser.error("--live requires the ARIS executable and KEI_API_KEY in the environment")
        binary = str(Path(binary).resolve())
        report["binary_sha256"] = hashlib.sha256(Path(binary).read_bytes()).hexdigest()
        report["results"] = {}
        with tempfile.TemporaryDirectory(prefix="aris-cache-") as root:
            for idx, model in enumerate(models):
                sessions = [sample(binary, model, Path(root) / f"{idx}-{i}", questions, args) for i in range(2)]
                report["results"][model] = dict(sessions=sessions, **gate(sessions, args.gate, args.threshold / 100))
        report["passed"] = all(r["passed"] for r in report["results"].values())
    else:
        report["passed"] = None
    result = json.dumps(report, ensure_ascii=False, indent=2)
    if args.output:
        args.output.write_text(result + "\n", encoding="utf-8")
    else:
        print(result)
    return 1 if report["passed"] is False else 0


if __name__ == "__main__":
    sys.exit(main())
