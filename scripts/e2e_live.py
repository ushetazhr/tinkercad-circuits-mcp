#!/usr/bin/env python3
"""End-to-end live check for tk-mcp against a real Tinkercad Circuits tab.

Everything here goes through the MCP server over stdio — the same surface a
model sees — so a pass proves the seven tools work together on a live circuit,
not just in unit tests.

Flow
----
1. tk_session_attach on the Chrome DevTools port.
2. tk_circuit_read_netlist and endpoint resolution (Arduino / resistor / LED).
3. tk_circuit_auto_wire dry_run, then the real drag-and-verify pass.
4. tk_circuit_audit_electrical.
5. tk_circuit_code_and_sim: status -> set_code -> start -> serial_read.
6. tk_inspect_canvas screenshot saved under artifacts/.
7. tk_circuit_code_and_sim stop.

Usage
-----
    python scripts/e2e_live.py            # uses TK_MCP_EXE / TK_CDP_PORT if set
    python scripts/e2e_live.py --keep-running

Exit code 0 only when wiring, audit, compile, serial output, screenshot and
stop all report success.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import pathlib
import subprocess
import sys
import time

DEFAULT_EXE = "D:/HERMES/_SYSTEM/cargo-target/release/tk-mcp.exe"
DEFAULT_PORT = 9222

SKETCH = """// Blink on D13 + serial handshake, injected by tk_circuit_code_and_sim.
void setup()
{
  pinMode(13, OUTPUT);
  Serial.begin(9600);
  Serial.println("CIRCUIT_OK");
}

void loop()
{
  digitalWrite(13, HIGH);
  delay(500);
  digitalWrite(13, LOW);
  delay(500);
  Serial.println("CIRCUIT_OK");
}
"""


class McpError(RuntimeError):
    pass


class McpClient:
    """Minimal stdio JSON-RPC client for the tk-mcp server."""

    def __init__(self, exe: str) -> None:
        self.proc = subprocess.Popen(
            [exe],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            encoding="utf-8",
            bufsize=1,
        )
        self.next_id = 0

    def _write(self, payload: dict) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(payload) + "\n")
        self.proc.stdin.flush()

    def _read_until(self, wanted_id: int, timeout: float) -> dict:
        assert self.proc.stdout is not None
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                raise McpError(f"server closed the stream while waiting for id={wanted_id}")
            line = line.strip()
            if not line.startswith("{"):
                continue
            message = json.loads(line)
            if message.get("id") == wanted_id:
                return message
        raise McpError(f"timeout after {timeout}s waiting for id={wanted_id}")

    def request(self, method: str, params: dict | None = None, timeout: float = 120.0) -> dict:
        self.next_id += 1
        message_id = self.next_id
        payload = {"jsonrpc": "2.0", "id": message_id, "method": method}
        if params is not None:
            payload["params"] = params
        self._write(payload)
        response = self._read_until(message_id, timeout)
        if "error" in response:
            raise McpError(f"{method}: {response['error']}")
        return response["result"]

    def initialize(self) -> dict:
        result = self.request(
            "initialize",
            {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "e2e", "version": "0"},
            },
        )
        self._write({"jsonrpc": "2.0", "method": "notifications/initialized"})
        return result

    def call_raw(self, tool: str, arguments: dict | None = None, timeout: float = 120.0) -> dict:
        return self.request(
            "tools/call",
            {"name": tool, "arguments": arguments or {}},
            timeout=timeout,
        )

    def call(self, tool: str, arguments: dict | None = None, timeout: float = 120.0) -> dict:
        result = self.call_raw(tool, arguments, timeout)
        text = ""
        for block in result.get("content") or []:
            if block.get("type") == "text":
                text += block.get("text") or ""
        if result.get("isError"):
            raise McpError(f"{tool} failed: {text.strip()[:800]}")
        try:
            return json.loads(text)
        except json.JSONDecodeError:
            return {"raw": text}

    def close(self) -> None:
        try:
            if self.proc.stdin:
                self.proc.stdin.close()
            self.proc.wait(timeout=10)
        except Exception:
            self.proc.kill()


def find_component(netlist: dict, needle: str) -> dict:
    for component in netlist.get("components") or []:
        if needle.lower() in str(component.get("type", "")).lower():
            return component
    raise McpError(f"no component matching '{needle}' in the netlist")


def endpoint(component: dict, pin_name: str) -> str:
    for pin in component.get("pins") or []:
        if str(pin.get("name")) == pin_name and pin.get("x") is not None:
            return f"{component['id']}.{pin_name}"
    raise McpError(f"component {component['id']} has no usable pin '{pin_name}'")


def summarise_netlist(netlist: dict) -> dict:
    return {
        "components": [
            {
                "id": c.get("id"),
                "type": c.get("type"),
                "value": c.get("value"),
                "box": c.get("bounding_box"),
            }
            for c in netlist.get("components") or []
        ],
        "wires": len(netlist.get("wires") or []),
        "note": netlist.get("note"),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default=os.environ.get("TK_MCP_EXE", DEFAULT_EXE))
    parser.add_argument("--port", type=int, default=int(os.environ.get("TK_CDP_PORT", DEFAULT_PORT)))
    parser.add_argument("--keep-running", action="store_true", help="leave the simulation running")
    parser.add_argument("--skip-wire", action="store_true", help="reuse the existing wiring")
    args = parser.parse_args()

    if not pathlib.Path(args.exe).exists():
        print(f"e2e: missing {args.exe} — run cargo build --release", file=sys.stderr)
        return 2

    steps: list[dict] = []

    def record(name: str, payload: dict) -> None:
        steps.append({"step": name, "payload": payload})
        print(f"\n=== {name} ===")
        print(json.dumps(payload, indent=2)[:2500])

    client = McpClient(args.exe)
    try:
        info = client.initialize()
        record("initialize", {"server": info.get("serverInfo")})

        attach = client.call("tk_session_attach", {"port": args.port})
        record("tk_session_attach", attach)
        if not attach.get("circuits_ready"):
            print("e2e: the attached tab is not a Circuits editor", file=sys.stderr)
            return 2

        netlist = client.call("tk_circuit_read_netlist")
        record("tk_circuit_read_netlist", summarise_netlist(netlist))

        arduino = find_component(netlist, "arduino")
        resistor = find_component(netlist, "resistor")
        led = find_component(netlist, "led")

        connections = [
            {"from": endpoint(arduino, "D13"), "to": endpoint(resistor, "Terminal 2")},
            {"from": endpoint(resistor, "Terminal 1"), "to": endpoint(led, "Anode")},
            {"from": endpoint(led, "Cathode"), "to": endpoint(arduino, "GND")},
        ]
        record("planned_endpoints", {"connections": connections})

        wiring_ok: bool | None = None if args.skip_wire else False
        if not args.skip_wire:
            dry = client.call("tk_circuit_auto_wire", {"connections": connections, "dry_run": True})
            record("tk_circuit_auto_wire[dry_run]", dry)
            if dry.get("planned"):
                wired = client.call("tk_circuit_auto_wire", {"connections": connections}, timeout=180)
                record("tk_circuit_auto_wire", wired)
                wiring_ok = bool(wired.get("ok")) and not wired.get("failures")
            elif dry.get("skipped"):
                wiring_ok = True
            else:
                wiring_ok = False

        netlist_after = client.call("tk_circuit_read_netlist")
        record(
            "netlist_after_wiring",
            {
                "wires": len(netlist_after.get("wires") or []),
                "wire_endpoints": [
                    {"from": w.get("from"), "to": w.get("to")} for w in (netlist_after.get("wires") or [])
                ],
            },
        )

        audit = client.call("tk_circuit_audit_electrical", {})
        record("tk_circuit_audit_electrical", audit)

        status = client.call("tk_circuit_code_and_sim", {"action": "status"})
        record("tk_circuit_code_and_sim[status]", status)

        injected = client.call("tk_circuit_code_and_sim", {"action": "set_code", "code": SKETCH})
        record("tk_circuit_code_and_sim[set_code]", injected)

        started = client.call("tk_circuit_code_and_sim", {"action": "start"}, timeout=180)
        record("tk_circuit_code_and_sim[start]", started)

        serial = client.call("tk_circuit_code_and_sim", {"action": "serial_read"})
        record("tk_circuit_code_and_sim[serial_read]", serial)

        shot = client.call_raw("tk_inspect_canvas", {"canvas_only": True, "max_px": 1400})
        artifacts = pathlib.Path(__file__).resolve().parent.parent / "artifacts"
        artifacts.mkdir(exist_ok=True)
        png_path = None
        for block in shot.get("content") or []:
            if block.get("type") == "image" and block.get("data"):
                stamp = time.strftime("%Y%m%d-%H%M%S")
                png_path = artifacts / f"e2e-{stamp}.png"
                png_path.write_bytes(base64.b64decode(block["data"]))
                break
        shot_summary = {"saved": str(png_path) if png_path else None, "blocks": len(shot.get("content") or [])}
        record("tk_inspect_canvas", shot_summary)

        stopped = {"skipped": args.keep_running}
        if not args.keep_running:
            stopped = client.call("tk_circuit_code_and_sim", {"action": "stop"})
            record("tk_circuit_code_and_sim[stop]", stopped)

        serial_text = json.dumps(serial)
        checks = {
            "wiring": "skipped" if wiring_ok is None else wiring_ok,
            "audit_no_errors": not (audit.get("summary") or {}).get("error_count")
            if isinstance(audit.get("summary"), dict)
            else audit.get("ok") is True,
            "compiled": bool(started.get("compiled")),
            "simulator_started": bool(started.get("simulator_started")),
            "serial_has_CIRCUIT_OK": "CIRCUIT_OK" in serial_text,
            "screenshot_saved": png_path is not None,
            "stopped": bool(stopped.get("skipped")) or bool(stopped.get("stopped")),
        }
        record("checks", checks)
        failed = [name for name, ok in checks.items() if not ok]
        record("verdict", {"ok": not failed, "failed": failed})
        return 0 if not failed else 1
    finally:
        client.close()


if __name__ == "__main__":
    sys.exit(main())
