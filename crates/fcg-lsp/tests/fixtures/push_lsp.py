#!/usr/bin/env python3
"""Push-diagnostics-only LSP mock. Markers in the document text pick the behaviour:
SILENT never publishes, STALE publishes for the previous version, else the current one."""
import json
import sys


def read_msg():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        text = line.decode("utf-8", errors="replace").strip()
        if not text:
            if length is not None:
                break
            continue
        if text.lower().startswith("content-length:"):
            length = int(text.split(":", 1)[1].strip())
    return json.loads(sys.stdin.buffer.read(length).decode("utf-8"))


def send_msg(obj):
    raw = json.dumps(obj).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(raw)}\r\n\r\n".encode("ascii") + raw)
    sys.stdout.buffer.flush()


def publish(uri, version):
    send_msg({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {"uri": uri, "version": version, "diagnostics": []},
    })


while True:
    msg = read_msg()
    if msg is None:
        break
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": {"capabilities": {}}})
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        doc = params["textDocument"]
        changes = params.get("contentChanges")
        text = changes[0]["text"] if changes else doc["text"]
        if "SILENT" in text:
            continue
        publish(doc["uri"], doc["version"] - 1 if "STALE" in text else doc["version"])
    elif method == "shutdown":
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": None})
    elif method == "exit":
        break
