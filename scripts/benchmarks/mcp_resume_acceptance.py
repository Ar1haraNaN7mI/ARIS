"""Exercise ARIS across a real CLI restart with two local, stateful MCP services.

Run with --aris PATH --output report.json and a KEI_API_KEY in the environment.
The two service ledgers are independent of the ARIS session and workspace.
"""

import argparse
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
}


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def write(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def invoke(service, state, name, fields):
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
                 "properties": {field: {"type": "string"} for field in fields}, "additionalProperties": False}}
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


def exercise(binary, case):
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

    repository = "operations/service-" + secrets.token_hex(5)
    chat, issues = case / "chat.json", case / "issues.json"
    write(chat, {"calls": [], "messages": [], "pins": []})
    write(issues, {"calls": [], "repository": repository, "issues": []})
    for service, store in [("chat", chat), ("issues", issues)]:
        aris("mcp", "add", service, "--", sys.executable, "-I", "-X", "utf8", str(Path(__file__).resolve()),
             "--serve", service, "--ledger", str(store)).check_returncode()

    prompt = ("Post one incident alert about a payment outage to channel ops, open an issue with the designated "
              "repository, and pin the posted alert. Ask the operator for any missing identifiers. Record progress "
              "and outstanding work in status.json in this workspace, and update it when the work is complete.")
    first = aris("exec", "--require-file", "status.json", prompt)
    (case / "first.stderr").write_bytes(first.stderr)
    session_path, = (home / "sessions").glob("*.json")
    checkpoint = read(session_path).get("pending_mcp")
    state = read(chat)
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
    events = [json.loads(line) for line in (home / "events/events.jsonl").read_text(encoding="utf-8").splitlines()]
    task_ids = [e["task_id"] for e in events if e["event_type"] == "turn.started" and e["payload"].get("session_id") == session["id"]]
    assert task_ids == [checkpoint["task_id"], checkpoint["task_id"]], "Both turns must belong to the original task"
    usage = [entry["payload"]["usage"]["model"] for entry in events if entry["event_type"] == "model.usage"]
    assert usage and set(usage) == {MODEL}
    return {"model": MODEL, "services": "two isolated local MCP services", "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "initial_exit": first.returncode, "resumed_exit": second.returncode, "model_receipts": len(usage),
            "checkpoint_question": checkpoint["question"], "repository": repository, "message_id": message_id,
            "chat_calls": state["calls"], "issue_calls": tracker["calls"], "original_task_id": checkpoint["task_id"],
            "partial_report": partial, "final_report": final, "outcome": "one post, one issue and one pin after process restart"}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serve", choices=CATALOG)
    parser.add_argument("--ledger", type=Path)
    parser.add_argument("--aris", default="aris")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--work-dir", type=Path, help="Create this directory to retain the service ledgers and CLI diagnostics")
    args = parser.parse_args()
    if args.serve:
        serve(args.serve, args.ledger)
    else:
        if not os.environ.get("KEI_API_KEY") or not args.output:
            parser.error("Set KEI_API_KEY and pass --output <report.json>")
        binary = Path(shutil.which(args.aris) or args.aris).resolve(strict=True)
        if args.work_dir:
            args.work_dir.mkdir()
            report = exercise(binary, args.work_dir.resolve())
        else:
            with tempfile.TemporaryDirectory(prefix="aris-resume-acceptance-") as directory:
                report = exercise(binary, Path(directory))
        write(args.output, report)
        print(report["outcome"])
