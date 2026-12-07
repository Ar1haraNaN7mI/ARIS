"""ARIS agent adapter for the Omnionix AgentBench v0.2.9 command contract."""

import argparse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
import tempfile
from threading import Thread


MODEL = "gpt-6.2-sol"
GATEWAY = "https://kei-code.com/v1"
TOOL_FILES = {"tools.py", "mcp_server.py"}
PRIVATE = {".agentbench_internal", ".aris", "__pycache__"}
ROOT = Path(__file__).resolve().parents[2]

# Keep the generated tool's state and evaluator-side source outside the model's
# workspace. Forward its public command or individual JSON-RPC lines unchanged.
CLIENT = '''import json, sys
from urllib.request import Request, urlopen

def call(args, stdin):
    body = json.dumps({"args": args, "stdin": stdin}).encode()
    with urlopen(Request(ENDPOINT, data=body), timeout=30) as stream:
        result = json.load(stream)
    sys.stdout.write(result["stdout"])
    sys.stdout.flush()
    sys.stderr.write(result["stderr"])
    return result["code"]

if MCP:
    for line in sys.stdin:
        if call([], line):
            sys.exit(1)
else:
    sys.exit(call(sys.argv[1:], ""))
'''


@contextmanager
def tool_bridge(source, stage):
    available = [name for name in TOOL_FILES if (source / name).is_file()]
    if not available:
        yield
        return
    token = secrets.token_hex(16)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            name = self.path.rsplit("/", 1)[-1]
            if name not in available or self.path != f"/{token}/{name}":
                self.send_error(404)
                return
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            proc = subprocess.run([sys.executable, "-I", "-X", "utf8", str(source / name), *request["args"]],
                                  cwd=source, input=request["stdin"], capture_output=True,
                                  encoding="utf-8", env=tool_env(), timeout=25)
            response = json.dumps({"stdout": proc.stdout, "stderr": proc.stderr, "code": proc.returncode}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(response)))
            self.end_headers()
            self.wfile.write(response)

    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        for name in available:
            endpoint = f"http://127.0.0.1:{server.server_port}/{token}/{name}"
            (stage / name).write_text(f"ENDPOINT = {endpoint!r}\nMCP = {name == 'mcp_server.py'}\n" + CLIENT, encoding="utf-8")
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield
        finally:
            server.shutdown()
            thread.join()


def tool_env():
    names = ("PATH", "PATHEXT", "SystemRoot", "COMSPEC", "TEMP", "TMP", "HOME", "USERPROFILE",
             "LOCALAPPDATA", "APPDATA", "PROGRAMFILES", "WINDIR", "LANG")
    return {**{name: os.environ[name] for name in names if name in os.environ}, "PYTHONUTF8": "1"}


def workspace_files(path):
    return {f.relative_to(path) for f in path.rglob("*")
            if f.is_file() and not f.is_symlink() and not (PRIVATE & set(f.relative_to(path).parts))
            and f.relative_to(path).as_posix() not in TOOL_FILES}


def run_episode(args):
    binary = shutil.which(os.getenv("OMNIONIX_ARIS_BIN", "aris"))
    if not binary or not os.environ.get("KEI_API_KEY") or os.getenv("KEI_BASE_URL", GATEWAY) != GATEWAY:
        raise ValueError("Set OMNIONIX_ARIS_BIN and KEI_API_KEY for the KEI endpoint")
    source = args.workspace.resolve()
    if args.result.resolve() != source / "agent_result.json":
        raise ValueError("Unexpected result path")
    task = json.loads(args.task.read_text(encoding="utf-8"))
    prompt = args.prompt.read_text(encoding="utf-8")
    prompt += "\nPublic task manifest:\n" + json.dumps(task, ensure_ascii=False)
    prompt += ("\nComplete this episode in the current workspace using its public inputs and documented "
               "local interfaces. Write the deliverables to disk, including agent_result.json. "
               "Use relative paths. Only the current workspace belongs to this episode.")
    with tempfile.TemporaryDirectory(prefix="aris-omnionix-") as temp:
        directory = Path(temp)
        stage, home = directory / "work", directory / "home"
        stage.mkdir()
        home.mkdir()
        inputs = workspace_files(source)
        for rel in inputs:
            (stage / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source / rel, stage / rel)
        (home / "settings.toml").write_text(
            "computer_enabled = false\nsecurity_research_mode = false\nmemory_generate = false\nmemory_inject = false\n", encoding="utf-8")
        config = directory / "config.toml"
        text = (ROOT / "config/default.toml").read_text(encoding="utf-8")
        text = text.replace("[learn]\nenabled = true", "[learn]\nenabled = false").replace(
            "scheduler_enabled = true", "scheduler_enabled = false")
        config.write_text(text, encoding="utf-8")
        env = dict(tool_env(), KEI_API_KEY=os.environ["KEI_API_KEY"], KEI_BASE_URL=GATEWAY, ARIS_MODEL=MODEL,
                   ARIS_HOME=str(home), PYTHONDONTWRITEBYTECODE="1")
        cmd = [binary, "--config", str(config), "--workspace", str(stage), "--sandbox", "workspace-write",
               "--ask-for-approval", "never", "exec", prompt]
        with tool_bridge(source, stage):
            try:
                proc = subprocess.run(cmd, cwd=stage, env=env, stdout=subprocess.DEVNULL,
                                      stderr=subprocess.DEVNULL, timeout=240)
                exit_code = proc.returncode
            except subprocess.TimeoutExpired:
                print("[ERROR] ARIS exceeded the 240-second process limit.")
                exit_code = 124
        # Return final workspace changes, including any changes to public test
        # files, so the official scorer can penalize them. Preserve server state.
        outputs = workspace_files(stage)
        for rel in inputs - outputs:
            (source / rel).unlink()
        for rel in outputs:
            if rel.as_posix() == "token_report.json":
                continue  # Only provider receipts carry usage information.
            (source / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(stage / rel, source / rel)
        # The official optional FinOps module prices unknown models as GPT-4o.
        # Report real counts outside that marker to avoid publishing a false cost.
        events = home / "events/events.jsonl"
        receipts = []
        if events.is_file():
            for line in events.read_text(encoding="utf-8").splitlines():
                event = json.loads(line)
                if event["event_type"] == "model.usage":
                    data = event["payload"]["usage"]
                    receipts.append({key: data.get(key) for key in ("model", "input_tokens", "output_tokens")})
        print("[OBSERVATION] Model receipts " + json.dumps(receipts))
        for session in (home / "sessions").glob("*.json"):
            for event in json.loads(session.read_text(encoding="utf-8")).get("events", []):
                if event["type"] == "tool_call":
                    print("[TOOL_CALL] " + event["name"])
        if not receipts or any(r["model"] != MODEL for r in receipts):
            print("[ERROR] Missing or unexpected model receipt.")
            return exit_code or 1
        return exit_code


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("task", "workspace", "result", "prompt"):
        parser.add_argument("--" + arg, required=True, type=Path)
    raise SystemExit(run_episode(parser.parse_args()))
