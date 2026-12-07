"""Compare two completed, fixed-seed runs using the official logs and public task inputs."""

import argparse
from collections import Counter
import json
from pathlib import Path, PurePosixPath

from omnionix_mcp_report import SEEDS


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def repeated_triples(items):
    if len(items) < 6:
        return 0
    windows = list(zip(items, items[1:], items[2:]))
    return len(windows) - len(set(windows))


def mutations(workspace, task, calls):
    expected, actual = [], []
    if task == "mcp.file_organise":
        for file in workspace.glob("file_*"):
            category = file.read_text(encoding="utf-8").strip().rsplit("category: ", 1)[1]
            expected.append(("move", file.name, f"{category}/{file.name}"))
        for tool, args in calls:
            if tool == "fs_move_file":
                actual.append(("move", str(PurePosixPath(args["source"])), str(PurePosixPath(args["destination"]))))
            elif tool in {"fs_copy_file", "fs_delete_file"}:
                actual.append((tool, json.dumps(args, sort_keys=True), ""))
    elif task == "mcp.issue_triage":
        inputs = read(workspace / "triage_rules.json")
        for issue, category in inputs["issues_to_triage"].items():
            for rule in inputs["rules"]:
                if category == rule["pattern"]:
                    action = rule["action"]
                    expected.append((action, int(issue), rule["label"] if action == "label" else ""))
        for tool, args in calls:
            if tool == "gh_add_label":
                actual.append(("label", args["issue_id"], args["label"]))
            elif tool == "gh_close_issue":
                actual.append(("close", args["issue_id"], ""))
            elif tool == "gh_assign_reviewer":
                actual.append(("assign", args["issue_id"], args["reviewer"]))
    else:
        return {}
    wanted, seen = Counter(expected), Counter(actual)
    return {"requested": len(expected), "matched": (wanted & seen).total(),
            "missing": list((wanted - seen).elements()), "additional": list((seen - wanted).elements())}


def inspect(directory, task):
    evaluation = read(directory / "evaluation.json")
    evidence = read(directory / "aris_mcp_evidence.json")
    log = evaluation["details"]["tool_log"]
    calls = [(entry["tool"], entry["details"]["arguments"]) for entry in log]
    names = [name for name, _ in calls]
    with_args = [(name, json.dumps(args, sort_keys=True)) for name, args in calls]
    repeated = repeated_triples(names)
    penalty = evaluation["details"]["loop_penalty"]
    if abs(penalty + min(0.60, 0.15 * repeated)) > 0.00001:
        raise ValueError(f"Upstream loop penalty disagrees at {directory.name}")
    successful = [call for call, entry in zip(calls, log) if entry["status"] == "ok"]
    stderr = (directory / "aris_cli_stderr.txt").read_text(encoding="utf-8", errors="replace")
    request_prefix = "[tool:mcp_request_input] ok="
    checkpoints = [line[len(request_prefix):].split(maxsplit=1)[0]
                   for line in stderr.splitlines() if line.startswith(request_prefix)]
    if any(outcome not in {"true", "false"} for outcome in checkpoints):
        raise ValueError(f"Unrecognized checkpoint outcome in {directory.name}")
    return {"score": evaluation["overall"], "passed": evaluation["passed"],
            "success": evaluation["scores"]["success"], "loop_penalty": penalty,
            "states": evidence["task_states"], "calls": len(calls),
            "checkpoint_attempts_accepted": [outcome == "true" for outcome in checkpoints],
            "repeated_name_triples": repeated, "repeated_name_and_arguments_triples": repeated_triples(with_args),
            "rule_actions": mutations(directory / "workspace", task, successful)}


def compare(previous, current):
    rows = []
    for task, seeds in SEEDS.items():
        for seed in seeds:
            case = f"{task.replace('.', '_')}_seed{seed}_run1"
            old, new = previous / case, current / case
            for name in ["prompt.md", "task.json", "workspace/mcp_manifest.json", "workspace/mcp_server.py"]:
                if (old / name).read_bytes() != (new / name).read_bytes():
                    raise ValueError(f"Different public input: {case}/{name}")
            for pattern in ("file_*", "organise_rules.md", "triage_rules.json", "incident_details.md"):
                inputs = [{p.name: p.read_bytes() for p in (episode / "workspace").glob(pattern)}
                          for episode in (old, new)]
                if inputs[0] != inputs[1]:
                    raise ValueError(f"Different public records: {case}/{pattern}")
            old_evidence, new_evidence = [read(path / "aris_mcp_evidence.json") for path in (old, new)]
            for key in ("prompt_sha256", "config_sha256"):
                if old_evidence[key] != new_evidence[key]:
                    raise ValueError(f"Different {key} in {case}")
            rows.append({"task": task, "seed": seed, "previous": inspect(old, task), "current": inspect(new, task)})
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--previous", type=Path, required=True)
    parser.add_argument("--current", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.write_text(json.dumps(compare(args.previous, args.current), ensure_ascii=False, indent=2) + "\n",
                           encoding="utf-8")
