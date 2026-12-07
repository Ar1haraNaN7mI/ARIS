"""Stateful JSON-RPC peer for the native stdio integration tests. Python 3 stdlib."""
import json
import os
from pathlib import Path
import socket
import sys
import time


def send(message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


def reply(request_id, result):
    send({"id": request_id, "result": result})


def tool(name):
    return {"name": name, "description": name, "inputSchema": {"type": "object"}}


def run():
    if os.environ.get("MCP_FIXTURE_MODE") == "ignore-eof":
        listener = socket.socket()
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        Path("port").write_text(str(listener.getsockname()[1]), encoding="utf-8")
    ready = False
    pings = 0
    pending = []
    ids = set()
    count = 0
    hold_id = None
    for line in sys.stdin:
        message = json.loads(line)
        method = message.get("method")
        request_id = message.get("id")
        if method == "initialize":
            assert not ids and message["params"]["capabilities"] == {}
            send({"id": "server-ping", "method": "ping"})
            reply(request_id, {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}},
                               "serverInfo": {"name": "fixture", "version": "1"}})
        elif method is None:
            assert request_id == "server-ping" and message["result"] == {}
            pings += 1
        elif method == "notifications/initialized":
            ready = True
        elif method == "tools/list":
            assert ready and pings == 1
            if not message.get("params"):
                reply(request_id, {"tools": [tool("count")], "nextCursor": "page-two"})
            elif os.environ.get("MCP_FIXTURE_MODE") == "broken":
                reply(request_id, {"tools": [], "nextCursor": "page-two"})
            else:
                assert message["params"]["cursor"] == "page-two"
                reply(request_id, {"tools": [tool(n) for n in ("pair", "error", "hold", "rpc_error", "payload")]})
        elif method == "tools/call":
            count += 1
            name = message["params"]["name"]
            if name == "count":
                reply(request_id, {"content": [{"type": "text", "text": "count"}],
                                   "structuredContent": {"count": count, "pid": os.getpid(),
                                   "cwd": os.getcwd(), "secretInherited": "ARIS_MCP_TEST_SECRET" in os.environ,
                                   "configuredEnv": os.environ["MCP_FIXTURE_MODE"],
                                   "childMarker": os.environ["ARIS_MCP_CHILD"]}})
            elif name == "payload":
                incoming = message["params"]["arguments"]["data"]
                reply(request_id, {"content": [{"type": "text", "text": incoming or "!" * 500_000}]})
            elif name == "pair":
                pending.append((request_id, message["params"]["arguments"]["label"]))
                if len(pending) == 2:
                    for index, label in reversed(pending):
                        reply(index, {"content": [{"type": "text", "text": label}]})
                    pending.clear()
            elif name == "error":
                reply(request_id, {"content": [{"type": "image", "data": "YWJj", "mimeType": "image/png"}],
                                   "isError": True, "structuredContent": {"reason": "bad range"}})
            elif name == "rpc_error":
                send({"id": request_id, "error": {"code": -32602, "message": "bad input", "data": {"field": "n"}}})
            else:
                assert name == "hold"
                hold_id = request_id
                Path("holding").touch()
        elif method == "notifications/cancelled":
            assert message["params"]["requestId"] == hold_id
            Path("cancelled").touch()
            # A late reply to the cancelled request must not reach another caller.
            reply(hold_id, {"content": []})
        else:
            raise AssertionError(method)
        if method and request_id is not None:
            assert isinstance(request_id, int) and request_id not in ids
            ids.add(request_id)
    Path("closed").touch()
    if os.environ.get("MCP_FIXTURE_MODE") == "ignore-eof":
        time.sleep(60)


if __name__ == "__main__":
    run()
