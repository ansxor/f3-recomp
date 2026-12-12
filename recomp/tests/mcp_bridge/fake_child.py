"""A fake f3rt-tool for the bridge tests: `fake_child.py <mode> mcp --no-init`.

It speaks just enough MCP over stdio: initialize, tools/list and a few tools/call behaviours. Modes:
normal-a / normal-b (differ in their one extra tool), stall-handshake (never answers initialize) and
bad-protocol (answers initialize with an unsupported protocolVersion).
"""

import json
import os
import sys
from typing import Any

Json = dict[str, Any]


def compact(value: Any) -> str:
    return json.dumps(value, separators=(",", ":"))


def write(message: Json) -> None:
    _ = sys.stdout.write(compact(message) + "\n")
    sys.stdout.flush()


def reply(request_id: Any, result: Json) -> None:
    write({"jsonrpc": "2.0", "id": request_id, "result": result})


def text_result(text: str, error: bool = False) -> Json:
    return {"content": [{"type": "text", "text": text}], "isError": error}


def tool(name: str) -> Json:
    return {
        "name": name,
        "description": name,
        "inputSchema": {"type": "object", "properties": {}},
    }


def main(mode: str) -> None:
    only = "only_a" if mode == "normal-a" else "only_b"
    tools = [tool(name) for name in ("echo", "hang", "step", "read", "init", "die", only)]
    for line in sys.stdin:
        try:
            message: Any = json.loads(line)
        except ValueError:
            continue
        if not isinstance(message, dict):
            continue
        request: Json = message  # pyright: ignore[reportUnknownVariableType]
        method: Any = request.get("method", "")
        request_id: Any = request.get("id")
        params: Any = request.get("params")
        if not isinstance(params, dict):
            params = {}
        if request_id is None:
            continue
        if method == "initialize":
            if mode == "stall-handshake":
                continue
            version: Any = "1999-01-01" if mode == "bad-protocol" else params.get("protocolVersion", "2025-11-25")
            reply(
                request_id,
                {
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "fake", "version": "0"},
                },
            )
        elif method == "tools/list":
            reply(request_id, {"tools": tools})
        elif method == "tools/call":
            name: Any = params.get("name", "")
            arguments: Any = params.get("arguments", {})
            if name in ("hang", "step"):
                continue
            if name == "die":
                os._exit(0)
            if name == "init":
                reply(request_id, text_result("init " + compact(arguments)))
            elif name == "read":
                reply(request_id, text_result(compact(arguments)))
            else:
                reply(request_id, text_result(f"from {mode} {name}"))


if __name__ == "__main__":
    main(sys.argv[1])
