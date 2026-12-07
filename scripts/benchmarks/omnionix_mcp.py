"""Run ARIS against the unmodified Omnionix MCP suite, or serve its stdio facade."""

import argparse
from collections import Counter
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from omnionix import GATEWAY, MODEL, ROOT, tool_env, workspace_files


SERVER = "omnionix"
PREFIX = f"mcp.{SERVER}."
RECEIPTS = "aris_mcp_evidence.json"


def digest(value):
    raw = json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    return sha256(raw).hexdigest()


def call_record(name, arguments):
    return {"name": name, "arguments_sha256": digest(arguments)}


def stdio(server, trace):
    """Adapt framing only. Domain responses and tool definitions come from upstream."""
    with subprocess.Popen([sys.executable, "-I", "-X", "utf8", str(server)], cwd=server.parent, env=tool_env(),
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8", bufsize=1) as child:
        try:
            for line in sys.stdin:
                request = json.loads(line)
                method = request.get("method")
                if "id" not in request:
                    continue
                reply = {"jsonrpc": "2.0", "id": request["id"]}
                if method == "initialize":
                    reply["result"] = {
                        "protocolVersion": request["params"]["protocolVersion"],
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "Omnionix AgentBench stdio adapter", "version": "1"},
                    }
                elif method == "ping":
                    reply["result"] = {}
                else:
                    child.stdin.write(json.dumps(request) + "\n")
                    child.stdin.flush()
                    reply = json.loads(child.stdout.readline())
                    if reply.get("id") != request["id"]:
                        raise ValueError("Upstream JSON-RPC response ID mismatch")
                    if method == "tools/call":
                        params = request["params"]
                        item = call_record(params["name"], params.get("arguments", {}))
                        item["upstream_response_sha256"] = digest(reply)
                        with trace.open("a", encoding="utf-8") as log:
                            log.write(json.dumps(item) + "\n")
                        content = reply.get("result", {}).get("content")
                        if isinstance(content, dict):
                            reply["result"]["content"] = [{"type": "text", "text": json.dumps(content, ensure_ascii=False)}]
                print(json.dumps(reply), flush=True)
        finally:
            child.stdin.close()


def evidence(home, trace, workspace):
    usage = []
    events = home / "events/events.jsonl"
    if events.exists():
        for line in events.read_text(encoding="utf-8").splitlines():
            event = json.loads(line)
            if event["event_type"] == "model.usage":
                receipt = event["payload"]["usage"]
                usage.append({k: receipt.get(k) for k in ("model", "input_tokens", "output_tokens")})
    native = []
    outcomes = {}
    checkpoints = []
    for path in (home / "sessions").glob("*.json"):
        session = json.loads(path.read_text(encoding="utf-8"))
        if checkpoint := session.get("pending_mcp"):
            checkpoints.append({
                "pending": [{"tool": item["tool"], "missing": item["missing"]} for item in checkpoint["pending"]],
                "completed": [item["tool"] for item in checkpoint["completed"]],
            })
        for event in session["events"]:
            if event["type"] == "tool_call" and event["name"].startswith(PREFIX):
                call = call_record(event["name"][len(PREFIX):], event["arguments"])
                native.append(dict(call, call_id=event["call_id"]))
            elif event["type"] == "tool_result":
                outcomes[event["call_id"]] = event["ok"]
    for call in native:
        call["ok"] = outcomes.get(call.pop("call_id"))
    forwarded = [json.loads(l) for l in trace.read_text(encoding="utf-8").splitlines()] if trace.is_file() else []
    official = [call_record(row["tool"], row["details"]["arguments"])
                for row in json.loads((workspace / ".agentbench_internal/tool_log.json").read_text(encoding="utf-8"))]

    def fingerprints(rows):
        return Counter((row["name"], row["arguments_sha256"]) for row in rows)

    snapshot = home / "events/tasks.snapshot.json"
    states = json.loads(snapshot.read_text(encoding="utf-8")) if snapshot.is_file() else {}
    return {
        "model_receipts": usage,
        "aris_native_calls": native,
        "forwarded_calls": forwarded,
        "official_calls": official,
        "call_multisets_match": fingerprints(native) == fingerprints(forwarded) == fingerprints(official),
        "checkpoints": checkpoints,
        "task_states": [item["state"] for item in states.get("tasks", [])],
        "run_states": [item["state"] for item in states.get("runs", [])],
    }


def episode(args):
    source = args.workspace.resolve()
    if args.result.resolve() != source / "agent_result.json" or not (source / "mcp_server.py").is_file():
        raise ValueError("Expected an official MCP episode")
    binary = shutil.which(os.getenv("OMNIONIX_ARIS_BIN", "aris"))
    if not binary or not os.environ.get("KEI_API_KEY") or os.getenv("KEI_BASE_URL", GATEWAY) != GATEWAY:
        raise ValueError("Set OMNIONIX_ARIS_BIN and KEI_API_KEY for the KEI endpoint")
    manifest = json.loads(args.task.read_text(encoding="utf-8"))
    prompt = args.prompt.read_text(encoding="utf-8") + "\nPublic task manifest:\n" + json.dumps(manifest)
    prompt += ("\nThe documented MCP server is connected through your native MCP tools. Use those tools for "
               "domain operations and read the supplied local task files for the required inputs. Write the "
               "requested agent_result.json with a summary, a numeric confidence from 0 to 1 and an artifacts array.")
    with tempfile.TemporaryDirectory(prefix="aris-native-mcp-") as temp:
        case = Path(temp)
        work, home, trace = case / "work", case / "home", case / "upstream.jsonl"
        work.mkdir()
        home.mkdir()
        inputs = workspace_files(source)
        for rel in inputs:
            (work / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source / rel, work / rel)
        # Only the private ARIS configuration receives the transport executable.
        command_args = ["-X", "utf8", str(Path(__file__).resolve()), "--stdio", str(source / "mcp_server.py"),
                        "--trace", str(trace)]
        (home / "mcp.toml").write_text(
            '[[servers]]\nname = "omnionix"\nenabled = true\n[servers.transport.stdio]\n'
            + "command = " + json.dumps(sys.executable) + "\nargs = " + json.dumps(command_args) + "\n", encoding="utf-8")
        (home / "settings.toml").write_text(
            "computer_enabled = false\nsecurity_research_mode = false\nmemory_generate = false\nmemory_inject = false\n", encoding="utf-8")
        config = case / "config.toml"
        config.write_text((ROOT / "config/default.toml").read_text(encoding="utf-8")
                          .replace("[learn]\nenabled = true", "[learn]\nenabled = false")
                          .replace("scheduler_enabled = true", "scheduler_enabled = false"), encoding="utf-8")
        env = dict(tool_env(), ARIS_HOME=str(home), KEI_API_KEY=os.environ["KEI_API_KEY"], KEI_BASE_URL=GATEWAY,
                   ARIS_MODEL=MODEL, PYTHONDONTWRITEBYTECODE="1")
        required = args.result.name
        cmd = [binary, "--workspace", str(work), "--config", str(config), "--sandbox", "workspace-write",
               "--ask-for-approval", "never", "exec", "--require-file", required, prompt]
        stderr_path = source.parent / "aris_cli_stderr.txt"
        try:
            with stderr_path.open("wb") as stderr:
                proc = subprocess.run(cmd, cwd=work, env=env, stdout=subprocess.DEVNULL, stderr=stderr, timeout=240)
                code = proc.returncode
        except subprocess.TimeoutExpired:
            print("[ERROR] ARIS exceeded the 240-second process limit.")
            code = 124
        outputs = workspace_files(work)
        for rel in inputs - outputs:
            (source / rel).unlink()
        for rel in outputs:
            if rel.as_posix() != "token_report.json":
                (source / rel).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / rel, source / rel)
        data = evidence(home, trace, source)
        data["prompt_sha256"] = sha256(prompt.encode("utf-8")).hexdigest()
        # Only the real output in ARIS's local workspace can satisfy the delivery
        # contract. The official simulated fs_write_file only returns its input.
        local_result = work / required
        data["local_result_sha256"] = sha256(local_result.read_bytes()).hexdigest() if local_result.is_file() else None
        stderr = stderr_path.read_bytes()
        data["stderr_sha256"] = sha256(stderr).hexdigest()
        lines = stderr.decode("utf-8", errors="replace").splitlines()
        data["cli_error"] = next((line for line in reversed(lines) if line.startswith("Error:")), None)
        data["binary_sha256"] = sha256(Path(binary).read_bytes()).hexdigest()
        data["config_sha256"] = sha256(config.read_bytes()).hexdigest()
        (source.parent / RECEIPTS).write_text(json.dumps(data, indent=2), encoding="utf-8")
        for call in data["aris_native_calls"]:
            print("[TOOL_CALL] " + PREFIX + call["name"])
        receipts = data["model_receipts"]
        print("[OBSERVATION] Model receipts " + json.dumps(receipts))
        if not data["call_multisets_match"] or not receipts or any(r["model"] != MODEL for r in receipts):
            print("[ERROR] Incomplete or mismatched trace.")
            return code or 1
        return code


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    if sys.argv[1:2] == ["--stdio"]:
        parser.add_argument("--stdio", required=True, type=Path)
        parser.add_argument("--trace", required=True, type=Path)
        arguments = parser.parse_args()
        stdio(arguments.stdio, arguments.trace)
    else:
        for flag in ("task", "workspace", "result", "prompt"):
            parser.add_argument("--" + flag, required=True, type=Path)
        raise SystemExit(episode(parser.parse_args()))
