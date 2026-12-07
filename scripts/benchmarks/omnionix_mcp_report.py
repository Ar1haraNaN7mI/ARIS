"""Extract auditable per-seed evidence from completed official MCP episodes."""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import subprocess
import sys


UPSTREAM = "6926e76e6ba558ae00038ee2708d6d04eaae40cc"
SEEDS = {
    "mcp.file_organise": (11, 29, 47),
    "mcp.issue_triage": (13, 31, 53),
    "mcp.incident_notify": (17, 37, 59),
}


def delivery_evidence(directory, evidence):
    result_path = directory / "workspace" / "agent_result.json"
    content = result_path.read_bytes() if result_path.is_file() else None
    fingerprint = hashlib.sha256(content).hexdigest() if content is not None else None
    if evidence["local_result_sha256"] != fingerprint:
        raise ValueError(f"Delivered file differs from the ARIS local result at {directory.name}")
    try:
        parsed = json.loads(content) if content is not None else None
    except (ValueError, UnicodeError):
        parsed = None
    valid = (
        isinstance(parsed, dict)
        and isinstance(parsed.get("summary"), str) and bool(parsed["summary"].strip())
        and type(parsed.get("confidence")) in (float, int) and 0 <= parsed["confidence"] <= 1
        and isinstance(parsed.get("artifacts"), list)
    )
    stderr = (directory / "aris_cli_stderr.txt").read_bytes()
    if hashlib.sha256(stderr).hexdigest() != evidence["stderr_sha256"]:
        raise ValueError(f"CLI diagnostic fingerprint mismatch at {directory.name}")
    return {
        "required_file": result_path.name, "present": content is not None,
        "valid_result_json": valid, "sha256": fingerprint,
        "run_states": evidence["run_states"], "task_states": evidence["task_states"],
        "checkpoints": evidence["checkpoints"], "stderr_sha256": evidence["stderr_sha256"],
        "cli_error": evidence["cli_error"],
    }


def collect(root, upstream, native, agent_revision):
    revision = subprocess.check_output(["git", "-C", str(upstream), "rev-parse", "HEAD"], text=True).strip()
    if revision != UPSTREAM:
        raise ValueError(f"Expected upstream revision {UPSTREAM}")
    sys.path.insert(0, str(upstream / "src"))
    from agentbench.runner import load_suite
    from agentbench.scoring import weighted_score

    standalone = load_suite(upstream / "scenarios/mcp_tool_selection.yaml")
    prior_profile = load_suite(upstream / "scenarios")
    snapshots = {}
    for path in root.glob("mcp_*/evaluation.json"):
        result = json.loads(path.read_text(encoding="utf-8"))
        key = result["task_id"], result["seed"]
        if key in snapshots:
            raise ValueError(f"Duplicate episode {key}")
        snapshots[key] = path.parent, result
    if set(snapshots) != {(task, seed) for task, seeds in SEEDS.items() for seed in seeds}:
        raise ValueError("The nine official MCP episodes must all be present")
    rows = []
    binaries, configurations = set(), set()
    for task, seeds in SEEDS.items():
        for seed in seeds:
            directory, result = snapshots[task, seed]
            log = (directory / "agent_stdout.txt").read_text(encoding="utf-8").splitlines()
            line, = [line for line in log if line.startswith("[OBSERVATION] Model receipts ")]
            receipts = json.loads(line.split("Model receipts ", 1)[1])
            if not receipts or any(r["model"] != "gpt-6.2-sol" for r in receipts):
                raise ValueError(f"Missing or incorrect model at {task}/{seed}")
            checks = result["scores"]
            penalty = result["details"]["loop_penalty"]
            # This is the order of operations in MCPToolUseFamily.evaluate.
            standalone_score = round(max(0.0, weighted_score(checks, standalone.weights) + penalty), 4)
            from_weight = standalone.weights if native else prior_profile.weights
            if result["overall"] != round(max(0.0, weighted_score(checks, from_weight) + penalty), 4):
                raise ValueError(f"Native weighted score mismatch for {task}/{seed}")
            if result["passed"] != (checks["success"] >= 0.99 and penalty == 0):
                raise ValueError(f"Official MCP pass threshold mismatch for {task}/{seed}")
            official = result["details"]["tool_log"]
            row = {
                "task": task, "seed": seed, "passed": result["passed"], "exit_code": result["exit_code"],
                "duration_s": result["duration_seconds"], "scores": checks, "loop_penalty": penalty,
                "official_overall": result["overall"], "standalone_overall": standalone_score,
                "official_tool_calls": len(official), "receipts": len(receipts),
                "input_tokens": sum(r["input_tokens"] for r in receipts),
                "output_tokens": sum(r["output_tokens"] for r in receipts),
                "evaluation_sha256": hashlib.sha256((directory / "evaluation.json").read_bytes()).hexdigest(),
            }
            if native:
                evidence = json.loads((directory / "aris_mcp_evidence.json").read_text(encoding="utf-8"))
                binaries.add(evidence["binary_sha256"])
                configurations.add(evidence["config_sha256"])
                logged = Counter((entry["tool"], hashlib.sha256(json.dumps(
                    entry["details"]["arguments"], ensure_ascii=False, sort_keys=True, separators=(",", ":")
                ).encode()).hexdigest()) for entry in official)
                counts = [Counter((call["name"], call["arguments_sha256"]) for call in evidence[key])
                          for key in ("aris_native_calls", "forwarded_calls", "official_calls")]
                if not evidence["call_multisets_match"] or any(count != logged for count in counts):
                    raise ValueError(f"Native calls and upstream actions do not match for {task}/{seed}")
                if receipts != evidence["model_receipts"]:
                    raise ValueError(f"Public usage evidence mismatch for {task}/{seed}")
                row["matched_native_calls"] = evidence["aris_native_calls"]
                if "local_result_sha256" in evidence:
                    row["delivery"] = delivery_evidence(directory, evidence)
                    row["prompt_sha256"] = evidence["prompt_sha256"]
                    row["operation_counts"] = dict(Counter(entry["tool"] for entry in official))
                    row["repeated_identical_calls"] = len(official) - len(logged)
                    if task == "mcp.incident_notify":
                        # The stock mock echoes arguments. Preserve exactly which targets
                        # were used so a counted action can be checked against task inputs.
                        fields = {"gh_create_issue": "repo", "slack_pin_message": "timestamp"}
                        row["incident_targets"] = []
                        for entry in official:
                            if field := fields.get(entry["tool"]):
                                row["incident_targets"].append({
                                    "tool": entry["tool"], "field": field,
                                    "value": entry["details"]["arguments"].get(field),
                                })
            rows.append(row)
    if native and (len(binaries) != 1 or len(configurations) != 1):
        raise ValueError("Executable or ARIS configuration changed between seeds")
    return {
        "upstream_commit": UPSTREAM, "agent_revision": agent_revision, "model": "gpt-6.2-sol",
        **({"binary_sha256": binaries.pop(), "config_sha256": configurations.pop()} if native else {}),
        "standalone_suite_sha256": hashlib.sha256((upstream / "scenarios/mcp_tool_selection.yaml").read_bytes()).hexdigest(),
        "integration": "native MCP over stdio" if native else "ARIS shell to official simulated MCP over stdio",
        "official_suite": str(standalone.name) if native else str(prior_profile.name),
        "official_suite_version": standalone.version if native else prior_profile.version,
        "scope": "All 3 MCP tasks and all 9 default seeds",
        "passed": sum(row["passed"] for row in rows), "total": len(rows),
        "nonzero_exits": sum(row["exit_code"] != 0 for row in rows),
        "official_overall": round(sum(row["official_overall"] for row in rows) / len(rows), 4),
        "standalone_overall": round(sum(row["standalone_overall"] for row in rows) / len(rows), 4),
        "standalone_weights": standalone.weights, "cases": rows,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True, help="Pinned official AgentBench checkout")
    parser.add_argument("--run", type=Path, required=True)
    parser.add_argument("--agent-revision", required=True)
    parser.add_argument("--native", action="store_true")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    report = collect(args.run.resolve(), args.upstream.resolve(), args.native, args.agent_revision)
    args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{report['passed']}/{report['total']} episodes passed, standalone weighted mean {report['standalone_overall']}")
