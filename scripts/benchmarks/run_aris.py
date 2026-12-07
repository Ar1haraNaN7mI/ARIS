"""Run a prepared public benchmark manifest through the installed ARIS CLI (billable)."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[2]
GATEWAY = "https://kei-code.com/v1"
TEXT_RULE = "Answer the user directly from the supplied prompt without calling tools or consulting other files."
CALL_RULE = "Use the benchmark plugin's native function when the user request calls for it. Use no other tools."


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def config_text(native):
    text = (ROOT / "config/default.toml").read_text(encoding="utf-8-sig")
    values = {"max_steps_per_turn": 2 if native else 1, "retry_max_attempts": 1,
              "scheduler_enabled": "false"}
    for field, new in values.items():
        text, count = re.subn(rf"(?m)^{field} = [^\n]+$", f"{field} = {new}", text)
        if count != 1:
            raise ValueError(f"Unexpected ARIS config key {field}")
    text, count = re.subn(r"(\[learn\]\s*enabled\s*=\s*)true\b", r"\g<1>false", text)
    if count != 1:
        raise ValueError("Could not disable learning for isolated cases")
    return text


def tool_trace(home):
    files = list((home / "sessions").glob("*.json"))
    if len(files) != 1:
        raise ValueError("Expected one saved ARIS session")
    events = json.loads(files[0].read_text(encoding="utf-8"))["events"]
    calls = {}
    step = 0
    for event in events:
        kind = event["type"]
        if kind == "step_start":
            step += 1
        elif kind == "tool_call":
            calls[event["call_id"]] = dict(step=step, name=event["name"], arguments=event["arguments"], ok=None)
        elif kind == "tool_result" and event["call_id"] in calls:
            calls[event["call_id"]]["ok"] = event["ok"]
    return list(calls.values())


def run_case(row, binary, model, native, timeout):
    start = time.monotonic()
    result = dict(id=row["id"], model=model, answer="", error=None, usage=[], tool_calls=[])
    with tempfile.TemporaryDirectory(prefix="aris-public-case-") as directory:
        case = Path(directory)
        home, workspace = case / "home", case / "work"
        home.mkdir()
        workspace.mkdir()
        (workspace / "AGENTS.md").write_text(CALL_RULE if native else TEXT_RULE, encoding="utf-8")
        if native:
            from bfcl import prepare_case
            prepare_case(home, workspace, row)
        cfg = case / "config.toml"
        cfg.write_text(config_text(native), encoding="utf-8")
        (home / "settings.toml").write_text(
            "security_research_mode = false\ncomputer_enabled = false\nmemory_generate = false\nmemory_inject = false\n",
            encoding="utf-8")
        env = {k: v for k, v in os.environ.items() if not k.startswith(("ARIS_", "KEI_", "OPENAI_", "DEEPSEEK_"))}
        env.update(ARIS_HOME=str(home), ARIS_MODEL=model, KEI_BASE_URL=GATEWAY, KEI_API_KEY=os.environ["KEI_API_KEY"])
        answer = case / "answer.txt"
        cmd = [binary, "--workspace", str(workspace), "--config", str(cfg),
               "--sandbox", "workspace-write" if native else "read-only", "--ask-for-approval", "never",
               "exec", row["prompt"], "--last-message-file", str(answer)]
        try:
            proc = subprocess.run(cmd, cwd=workspace, env=env, timeout=timeout,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            result["answer"] = answer.read_text(encoding="utf-8-sig") if answer.exists() else ""
            result["tool_calls"] = tool_trace(home)
            with (home / "events/events.jsonl").open(encoding="utf-8") as log:
                for line in log:
                    event = json.loads(line)
                    if event["event_type"] == "model.usage":
                        payload = event["payload"]
                        usage = payload["usage"]
                        result["usage"].append(dict(stage=payload["stage"], model=usage["model"],
                                                    input_tokens=usage.get("input_tokens"),
                                                    output_tokens=usage.get("output_tokens")))
            if proc.returncode:
                result["error"] = f"ARIS exited with code {proc.returncode}"
            elif not result["usage"] or any(r["stage"] != "chat" or r["model"] != model for r in result["usage"]):
                result["error"] = "Missing or unexpected foreground model receipt"
            elif not native and result["tool_calls"]:
                result["error"] = "Tool call in a closed-book case"
            elif not native and not result["answer"].strip():
                result["error"] = "Missing final answer"
        except subprocess.TimeoutExpired:
            result["error"] = "CLI timeout"
        except (OSError, ValueError, KeyError) as exc:
            result["error"] = f"Unusable ARIS result ({type(exc).__name__})"
        if result["error"]:
            result["answer"] = ""
    result["elapsed_s"] = round(time.monotonic() - start, 3)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prompts", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--model", default="gpt-6.2-sol")
    parser.add_argument("--binary", default="aris")
    parser.add_argument("--native-bfcl", action="store_true")
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("--timeout", type=int, default=180)
    args = parser.parse_args()
    binary = shutil.which(args.binary)
    if not binary or not os.environ.get("KEI_API_KEY") or args.jobs < 1 or args.timeout < 1:
        parser.error("Provide the ARIS binary, KEI_API_KEY and positive jobs / timeout")
    binary = str(Path(binary).resolve(strict=True))
    rows = [json.loads(s) for s in args.prompts.read_text(encoding="utf-8-sig").splitlines() if s.strip()]
    if not rows or len({str(r["id"]) for r in rows}) != len(rows) or not all(r["prompt"].strip() for r in rows):
        parser.error("The manifest must contain unique IDs and nonempty prompts")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    meta_path = args.output.with_suffix(".meta.json")
    if meta_path.exists() or args.output.exists():
        parser.error("Choose a fresh output path for each run")
    meta = dict(started_at=datetime.now(timezone.utc).isoformat(), model=args.model, gateway=GATEWAY,
                binary_sha256=sha256(Path(binary)), manifest_sha256=sha256(args.prompts),
                config_sha256=hashlib.sha256(config_text(args.native_bfcl).encode()).hexdigest(),
                cases=len(rows), jobs=args.jobs, timeout_s=args.timeout, native_bfcl=args.native_bfcl)
    meta_path.write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
    with args.output.open("x", encoding="utf-8", newline="\n") as stream, ThreadPoolExecutor(max_workers=args.jobs) as pool:
        for result in pool.map(lambda row: run_case(row, binary, args.model, args.native_bfcl, args.timeout), rows):
            stream.write(json.dumps(result, ensure_ascii=False) + "\n")
            stream.flush()
            print(f"{result['id']}  {result['error'] or 'recorded'}", flush=True)


if __name__ == "__main__":
    main()
