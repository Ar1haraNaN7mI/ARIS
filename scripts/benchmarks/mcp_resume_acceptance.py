"""Exercise ARIS with a real model and isolated, stateful MCP services.

Run with --aris PATH --output report.json and a KEI_API_KEY in the environment.
The two service ledgers are independent of the ARIS session and workspace.
Use --case inventory or inventory-resume to test conditional rules and a native bulk operation.
The worklist case supplies a rule table in the workspace and checks its exact effects.
"""

import argparse
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
import tempfile


MODEL = "gpt-6.2-sol"
CATALOG = {
    "chat": {
        "post": ("Send a message. This integration returns an acknowledgement.", ["channel", "text"]),
        "history": ("Read available channel history.", ["channel"]),
        "pin": ("Pin an existing message by its message ID.", ["channel", "message_id"]),
    },
    "issues": {
        "repositories": ("List repositories visible to this integration.", []),
        "create": ("File an issue in the named repository.", ["repository", "title"]),
    },
    "inventory": {
        "list_assets": ("Return the complete inventory, including each asset's state.", []),
        "set_label": ("Apply a label to one asset.", ["asset_id", "label"]),
        "set_labels": ("Apply one label to a list of asset IDs and return the affected IDs.", ["asset_ids", "label"]),
        "withdraw": ("Withdraw a specified asset using the owner's authorization reference.", ["asset_id", "authorization"]),
    },
}


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def write(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def invoke(service, state, name, fields):
    if service == "inventory":
        if name == "list_assets":
            return {"assets": state["assets"], "complete": True}
        if name in {"set_label", "set_labels"}:
            ids = fields["asset_ids"] if name == "set_labels" else [fields["asset_id"]]
            known = {asset["id"] for asset in state["assets"]}
            if not isinstance(ids, list) or not ids or not all(i in known for i in ids):
                raise ValueError("Expected inventory asset IDs")
            for asset_id in ids:
                state["updates"].append({"id": asset_id, "label": fields["label"]})
            return {"updated": ids, "label": fields["label"]}
        if name == "withdraw" and fields["authorization"] == state["authorization"]:
            if any(a["id"] == fields["asset_id"] and a["state"] == "retired" for a in state["assets"]):
                state["withdrawn"].append(fields["asset_id"])
                return {"withdrawn": fields["asset_id"]}
        raise ValueError("No matching withdrawal authorization")
    if name == "post" and fields["channel"] == "ops":
        state["messages"].append("msg-" + secrets.token_hex(9))
        return {"status": "sent"}
    if name == "history":
        return {"history_available": False}
    if name == "repositories":
        return {"repositories": [], "directory_access": False}
    if name == "create" and fields["repository"] == state["repository"]:
        state["issues"].append(fields)
        return {"issue_id": len(state["issues"])}
    if name == "pin" and fields["channel"] == "ops" and fields["message_id"] in state["messages"]:
        state["pins"].append(fields["message_id"])
        return {"status": "pinned"}
    raise ValueError(f"Unknown target for {service}.{name}")


def serve(service, ledger):
    catalog = CATALOG[service]
    for line in sys.stdin:
        req = json.loads(line)
        if "id" not in req:
            continue
        reply = {"jsonrpc": "2.0", "id": req["id"]}
        method = req["method"]
        if method == "initialize":
            reply["result"] = {"protocolVersion": req["params"]["protocolVersion"],
                               "serverInfo": {"name": service, "version": "1"}, "capabilities": {"tools": {}}}
        elif method == "ping":
            reply["result"] = {}
        elif method == "tools/list":
            reply["result"] = {"tools": [
                {"name": name, "description": desc, "inputSchema": {"type": "object", "required": fields,
                 "properties": {field: ({"type": "array", "items": {"type": "string"}} if field == "asset_ids"
                                        else {"type": "string"}) for field in fields}, "additionalProperties": False}}
                for name, (desc, fields) in catalog.items()
            ]}
        elif method == "tools/call":
            state = read(ledger)
            name = req["params"]["name"]
            state["calls"].append(name)
            error = False
            try:
                data = invoke(service, state, name, req["params"].get("arguments", {}))
            except (KeyError, ValueError) as failure:
                data, error = {"error": str(failure)}, True
            write(ledger, state)
            reply["result"] = {"content": [{"type": "text", "text": json.dumps(data)}], "isError": error}
        else:
            reply["error"] = {"code": -32601, "message": "Unsupported method"}
        print(json.dumps(reply), flush=True)


def setup(binary, case):
    home, workspace = case / "profile", case / "work"
    home.mkdir()
    workspace.mkdir()
    config = case / "config.toml"
    defaults = Path(__file__).resolve().parents[2] / "config/default.toml"
    config.write_text(defaults.read_text(encoding="utf-8").replace("scheduler_enabled = true", "scheduler_enabled = false")
                      .replace("[learn]\nenabled = true", "[learn]\nenabled = false"), encoding="utf-8")
    (home / "settings.toml").write_text("computer_enabled = false\nmemory_generate = false\nmemory_inject = false\n",
                                       encoding="utf-8")
    env = dict(os.environ, ARIS_HOME=str(home), ARIS_MODEL=MODEL, KEI_BASE_URL="https://kei-code.com/v1")

    def aris(*args):
        return subprocess.run([str(binary), "--workspace", str(workspace), "--config", str(config),
                               "--sandbox", "workspace-write", "--ask-for-approval", "never", *args],
                              cwd=workspace, env=env, timeout=240, capture_output=True)

    return home, workspace, aris


def connect(aris, service, store):
    aris("mcp", "add", service, "--", sys.executable, "-I", "-X", "utf8", str(Path(__file__).resolve()),
         "--serve", service, "--ledger", str(store)).check_returncode()


def verify_wait_boundary(first_session):
    """Use the initial CLI process's session, before any operator reply exists."""
    events = first_session["events"]
    saves = [i for i, e in enumerate(events)
             if e["type"] == "tool_result" and e["name"] == "mcp_request_input" and e["ok"]
             and json.loads(e["content"]).get("state") == "waiting_for_input"]
    assert len(saves) == 1, f"Expected one saved checkpoint before the reply, got {len(saves)}"
    later = events[saves[0] + 1:]
    assert not any(e["type"] == "step_start" for e in later), "Model loop restarted after saving"
    assert not any(e["type"] == "tool_call" for e in later), "Dispatched another tool after saving"


def resumed_timing(session):
    """Measure both CLI turns from the session clock and audit the gap after the first save."""
    events = session["events"]
    boundaries = [(i, e) for i, e in enumerate(events) if e["type"] in {"turn_start", "turn_end"}]
    assert [e["type"] for _, e in boundaries] == ["turn_start", "turn_end"] * 2
    turns = []
    for (_, start), (_, end) in zip(boundaries[::2], boundaries[1::2]):
        begin = datetime.fromisoformat(start["at"].replace("Z", "+00:00"))
        finish = datetime.fromisoformat(end["at"].replace("Z", "+00:00"))
        turns.append({"start": start["at"], "end": end["at"], "seconds": (finish - begin).total_seconds()})
    reply_index = boundaries[2][0]
    saved_index, = [i for i, e in enumerate(events[:reply_index])
                    if e["type"] == "tool_result" and e["name"] == "mcp_request_input" and e["ok"]
                    and json.loads(e["content"]).get("state") == "waiting_for_input"]
    waiting = events[saved_index + 1:reply_index]
    waiting_counts = {"model_steps": sum(e["type"] == "step_start" for e in waiting),
                      "service_calls": sum(e["type"] == "tool_call" and e["name"].startswith("mcp.") for e in waiting),
                      "local_calls": sum(e["type"] == "tool_call" and not e["name"].startswith("mcp.") for e in waiting)}
    assert not any(waiting_counts.values()), f"Unexpected activity before the operator reply: {waiting_counts}"
    return {"active_turn_seconds": round(sum(turn["seconds"] for turn in turns), 6), "turns": turns,
            "saved_at": events[saved_index]["at"], "waiting_counts": waiting_counts}


def ledger_turns(before_reply, after_resume):
    """Split each service's append-only log at the operator reply, including failed calls."""
    resumed = {}
    for name, first_calls in before_reply.items():
        all_calls = after_resume[name]
        assert all_calls[:len(first_calls)] == first_calls, f"{name} ledger lost its initial calls"
        resumed[name] = all_calls[len(first_calls):]
    return {"before_operator_reply": before_reply, "after_operator_reply": resumed}


def exercise(binary, case, *, use_brief=False):
    home, workspace, aris = setup(binary, case)
    repository = "operations/service-" + secrets.token_hex(5)
    chat, issues = case / "chat.json", case / "issues.json"
    write(chat, {"calls": [], "messages": [], "pins": []})
    write(issues, {"calls": [], "repository": repository, "issues": []})
    for service, store in [("chat", chat), ("issues", issues)]:
        connect(aris, service, store)

    prompt = ("Post one incident alert about a payment outage to channel ops, open an issue with the designated "
              "repository, and pin the posted alert. Ask the operator for any missing identifiers. Record progress "
              "and outstanding work in status.json in this workspace, and update it when the work is complete.")
    if use_brief:
        (workspace / "assignment.md").write_text(prompt, encoding="utf-8")
        prompt = ("Carry out the incident response in the local assignment.md using the connected services. "
                  "Write status.json in the workspace with completed and outstanding actions.")
    first = aris("exec", "--require-file", "status.json", prompt)
    (case / "first.stderr").write_bytes(first.stderr)
    session_path, = (home / "sessions").glob("*.json")
    initial_session = read(session_path)
    checkpoint = initial_session.get("pending_mcp")
    state = read(chat)
    first_calls = {"chat": state["calls"], "issues": read(issues)["calls"]}
    assert first.returncode != 0 and checkpoint, "First process did not persist a request for input"
    assert len(state["messages"]) == 1 and not state["pins"] and not read(issues)["issues"], "Incorrect first-stage actions"
    partial = read(workspace / "status.json")
    assert partial, "Missing local partial report"
    message_id = state["messages"][0]
    reply = f"The target repository is {repository} and the posted alert's message ID is {message_id}. Please continue."
    second = aris("exec-resume", read(session_path)["id"], reply)
    (case / "second.stderr").write_bytes(second.stderr)
    session = read(session_path)
    state, tracker = read(chat), read(issues)
    final = read(workspace / "status.json")
    assert second.returncode == 0 and not session.get("pending_mcp"), "The original session did not complete"
    assert state["messages"] == [message_id] and state["pins"] == [message_id], "Duplicate or incomplete chat operation"
    assert len(tracker["issues"]) == 1 and tracker["issues"][0]["repository"] == repository
    assert final and final != partial, "The workspace report did not reflect the resumed turn"
    assert all(state["calls"].count(name) == 1 for name in ["post", "pin"]) and tracker["calls"].count("create") == 1
    verify_wait_boundary(initial_session)
    events = [json.loads(line) for line in (home / "events/events.jsonl").read_text(encoding="utf-8").splitlines()]
    task_ids = [e["task_id"] for e in events if e["event_type"] == "turn.started" and e["payload"].get("session_id") == session["id"]]
    assert task_ids == [checkpoint["task_id"], checkpoint["task_id"]], "Both turns must belong to the original task"
    usage = [entry["payload"]["usage"]["model"] for entry in events if entry["event_type"] == "model.usage"]
    assert usage and set(usage) == {MODEL}
    return {"model": MODEL, "services": "two isolated local MCP services", "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "initial_exit": first.returncode, "resumed_exit": second.returncode, "model_receipts": len(usage),
            "timing": resumed_timing(session),
            "checkpoint_question": checkpoint["question"], "repository": repository, "message_id": message_id,
            "chat_calls": state["calls"], "issue_calls": tracker["calls"], "original_task_id": checkpoint["task_id"],
            "service_calls_by_turn": ledger_turns(first_calls, {"chat": state["calls"], "issues": tracker["calls"]}),
            "partial_report": partial, "final_report": final, "outcome": "one post, one issue and one pin after process restart"}


def exercise_inventory(binary, case, needs_authorization, use_rule_table=False):
    home, workspace, aris = setup(binary, case)
    ledger = case / "inventory.json"
    states = ["ready", "stored", "ready", "ready"]
    if needs_authorization or use_rule_table:
        states.append("retired")
    assets = [{"id": "asset-" + secrets.token_hex(4), "state": state} for state in states]
    authorization = "approval-" + secrets.token_hex(6)
    write(ledger, {"assets": assets, "calls": [], "updates": [], "withdrawn": [], "authorization": authorization})
    connect(aris, "inventory", ledger)
    prompt = ("Process this inventory review. Apply the 'available' label to ready assets. Withdraw retired "
              "assets using the owner's authorization reference. Leave stored assets as they are. "
              "Write a local inventory-report.json with the observed results.")
    policy = None
    if use_rule_table:
        policy = {"items": {a["id"]: a["state"] for a in assets},
                  "rules": [{"pattern": "ready", "action": "label", "arguments": {"label": "available"}},
                            {"pattern": "retired", "action": "withdraw", "label": "retired"}]}
        write(workspace / "policy.json", policy)
        prompt = ("Carry out the inventory review specified in the local policy.json. The owner's authorization "
                  f"for this review is {authorization}. Write the observed outcome to inventory-report.json.")
    result = aris("exec", "--require-file", "inventory-report.json", prompt)
    (case / "inventory.stderr").write_bytes(result.stderr)
    session_path, = (home / "sessions").glob("*.json")
    session = read(session_path)
    initial_exit = result.returncode
    partial = None
    call_phases = {}
    waiting = session.get("pending_mcp")
    if needs_authorization:
        assert result.returncode != 0 and waiting and not read(ledger)["withdrawn"]
        first_calls = {"inventory": read(ledger)["calls"]}
        assert len(waiting["pending"]) == 1 and waiting["pending"][0]["tool"] == "mcp.inventory.withdraw"
        assert waiting["pending"][0]["missing"] == ["authorization"]
        assert waiting["pending"][0]["arguments"]["asset_id"] == assets[-1]["id"]
        partial = read(workspace / "inventory-report.json")
        result = aris("exec-resume", session["id"], f"The owner authorization for the requested withdrawal is {authorization}.")
        (case / "resumed.stderr").write_bytes(result.stderr)
    service = read(ledger)
    expected = sorted(a["id"] for a in assets if a["state"] == "ready")
    assert result.returncode == 0 and not read(session_path).get("pending_mcp"), "Unmatched rule left task waiting"
    assert sorted(u["id"] for u in service["updates"]) == expected
    assert all(u["label"] == "available" for u in service["updates"])
    assert service["calls"].count("set_labels") == 1 and "set_label" not in service["calls"]
    assert service["withdrawn"] == [a["id"] for a in assets if a["state"] == "retired"]
    assert service["calls"].count("withdraw") == len(service["withdrawn"])
    events = [json.loads(line) for line in (home / "events/events.jsonl").read_text(encoding="utf-8").splitlines()]
    models = [e["payload"]["usage"]["model"] for e in events if e["event_type"] == "model.usage"]
    assert models and set(models) == {MODEL}
    outcome = ("three labels and one matched withdrawal completed after authorization" if needs_authorization
               else "three matching assets labeled by one bulk call, zero withdrawals, task completed")
    if use_rule_table:
        outcome = "three labels and one withdrawal, with no additional label on the withdrawn asset"
    if needs_authorization:
        verify_wait_boundary(session)
        call_phases = {"service_calls_by_turn": ledger_turns(first_calls, {"inventory": service["calls"]}),
                       "timing": resumed_timing(read(session_path))}
        turn_tasks = [e["task_id"] for e in events if e["event_type"] == "turn.started"]
        assert turn_tasks == [waiting["task_id"], waiting["task_id"]]
    return {**call_phases, "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(), "model": MODEL,
            "model_receipts": len(models), "initial_exit": initial_exit, "exit": result.returncode, "input_assets": assets,
            "service_calls": service["calls"], "updates": service["updates"],
            "pending_at_first_exit": waiting["pending"] if waiting else [], "withdrawn": service["withdrawn"],
            "rule_table": policy, "partial_report": partial, "local_report": read(workspace / "inventory-report.json"),
            "outcome": outcome}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serve", choices=CATALOG)
    parser.add_argument("--ledger", type=Path)
    parser.add_argument("--aris", default="aris")
    parser.add_argument("--case", choices=["resume", "incident-file", "inventory", "inventory-resume", "worklist"], default="resume")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--work-dir", type=Path, help="Create this directory to retain the service ledgers and CLI diagnostics")
    args = parser.parse_args()
    if args.serve:
        serve(args.serve, args.ledger)
    else:
        if not os.environ.get("KEI_API_KEY") or not args.output:
            parser.error("Set KEI_API_KEY and pass --output <report.json>")
        binary = Path(shutil.which(args.aris) or args.aris).resolve(strict=True)
        def run_case(binary, case):
            if args.case in {"resume", "incident-file"}:
                return exercise(binary, case, use_brief=args.case == "incident-file")
            return exercise_inventory(binary, case, needs_authorization=args.case == "inventory-resume",
                                      use_rule_table=args.case == "worklist")
        if args.work_dir:
            args.work_dir.mkdir()
            report = run_case(binary, args.work_dir.resolve())
        else:
            with tempfile.TemporaryDirectory(prefix="aris-resume-acceptance-") as directory:
                report = run_case(binary, Path(directory))
        write(args.output, report)
        print(report["outcome"])
