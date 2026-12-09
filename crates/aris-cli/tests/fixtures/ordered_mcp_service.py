import json
import sys
from pathlib import Path


ledger = Path(__file__).with_name("service-calls.jsonl")
tools = [
    {
        "name": name,
        "description": f"{name} one record",
        "inputSchema": {
            "type": "object",
            "properties": {"record": {"type": "string"}},
            "required": ["record"],
        },
    }
    for name in ("stamp", "seal")
]

for line in sys.stdin:
    msg = json.loads(line)
    if "id" not in msg:
        continue
    method = msg["method"]
    params = msg.get("params", {})
    if method == "initialize":
        result = {
            "protocolVersion": params["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "ledger", "version": "1"},
        }
    elif method == "tools/list":
        result = {"tools": tools}
    elif method == "tools/call":
        previous = ledger.read_text(encoding="utf-8").splitlines() if ledger.exists() else []
        action = [params["name"], params["arguments"]["record"]]
        # Hold the second record on its first request only.
        failed = action == ["seal", "bravo"] and not any(json.loads(row) == action for row in previous)
        receipt = f"{'held' if failed else 'sent'}-{len(previous) + 1}-{action[1]}"
        with ledger.open("a", encoding="utf-8") as output:
            print(json.dumps(action), file=output)
        result = {"content": [{"type": "text", "text": receipt}], "isError": failed}
    else:
        raise ValueError(method)
    print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}), flush=True)
