#!/usr/bin/env python3
"""Negative / edge-case live checks for tk-mcp (port 9222).

Each case asserts the *failure path* behaves: informative errors, no crash,
no hang, and nothing mutated when the call is supposed to be read-only.

1. tk_circuit_auto_wire with a bogus pin  -> ok:false, names the pin and lists
   the pins that do exist (dry_run: no mouse events, circuit untouched).
2. tk_circuit_audit_electrical on an offline netlist where an LED sits straight
   across the battery -> electrical linter must flag the missing series
   resistor / overcurrent instead of staying silent.
3. tk_circuit_code_and_sim with an Arduino sketch that cannot compile ->
   compile_status=error plus the real AVR-GCC text; the good sketch is restored
   and the simulation stopped afterwards.

Usage:
    python scripts/negative_live.py [--port 9222] [--exe PATH]
Exit code 0 only when all three cases behave as described.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

from e2e_live import DEFAULT_EXE, DEFAULT_PORT, McpClient, McpError  # noqa: E402

GOOD_SKETCH = """void setup()
{
  pinMode(13, OUTPUT);
  Serial.begin(9600);
  Serial.println("RESTORED_OK");
}

void loop()
{
  digitalWrite(13, HIGH);
  delay(500);
  digitalWrite(13, LOW);
  delay(500);
}
"""

BROKEN_SKETCH = """void setup()
{
  pinMode(13, OUTPUT)
}

void loop()
{
  digitalWrite(13, HIGH);
}
"""

# Arduino 5V -> LED -> GND, with no series resistor: a destructive topology
# represented only as an offline netlist (never assembled on the user's canvas).
OVERCURRENT_NETLIST = {
    "components": [
        {
            "id": "u1",
            "type": "Arduino Uno R3",
            "pins": [{"name": "5V"}, {"name": "GND"}],
        },
        {
            "id": "led1",
            "type": "LED",
            "properties": {"color": "red"},
            "pins": [{"name": "a"}, {"name": "k"}],
        },
    ],
    "wires": [
        {"from": "u1.5V", "to": "led1.a"},
        {"from": "led1.k", "to": "u1.GND"},
    ],
}

results: list[tuple[str, str, str]] = []


def record(name: str, ok: bool, detail: str) -> None:
    results.append((name, "PASS" if ok else "FAIL", detail))
    print(f"[{'PASS' if ok else 'FAIL'}] {name}: {detail}", flush=True)


def text_of(result: dict) -> str:
    return "".join(
        block.get("text") or ""
        for block in (result.get("content") or [])
        if block.get("type") == "text"
    )


def payload_of(result: dict) -> dict:
    text = text_of(result)
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        return {"raw": text}


def case_invalid_pin(client: McpClient, netlist: dict) -> None:
    """auto_wire must reject a pin that does not exist and teach the right ones."""
    arduino = next(
        (c for c in netlist.get("components") or [] if "arduino" in str(c.get("type", "")).lower()),
        None,
    )
    led = next(
        (c for c in netlist.get("components") or [] if "led" in str(c.get("type", "")).lower()),
        None,
    )
    if not arduino or not led:
        record("invalid_pin", False, "no Arduino/LED on the live circuit to build a bogus pin from")
        return

    led_pin = next((p["name"] for p in led.get("pins") or []), "a")
    request = {
        "connections": [{"from": f"{arduino['id']}.D99", "to": f"{led['id']}.{led_pin}"}],
        "dry_run": True,
    }
    result = client.call_raw("tk_circuit_auto_wire", request, timeout=90)
    payload = payload_of(result)
    message = json.dumps(payload, ensure_ascii=False) if payload else text_of(result)
    problems = payload.get("problems") or []
    # dry_run is a successful tool call even when a requested endpoint is
    # rejected; the invalid endpoint must appear in the planner's problems.
    rejected = bool(problems) or result.get("isError") is True or payload.get("ok") is False
    planned = payload.get("planned") or []
    nothing_drawn = not planned
    if problems:
        message += "\n" + "\n".join(str(problem) for problem in problems)
    lowered = message.lower()
    mentions_pin = "d99" in lowered
    hints_available = ("pins:" in lowered) or ("available" in lowered) or ("d13" in lowered)
    ok = rejected and mentions_pin and hints_available and nothing_drawn

    record(
        "invalid_pin",
        ok,
        f"rejected={rejected} mentions_pin={mentions_pin} hints_available={hints_available} "
        f"nothing_drawn={nothing_drawn} :: {message.strip()[:260]}",
    )
    return



def case_overcurrent(client: McpClient) -> None:
    """The linter must catch an LED with no series resistor (offline netlist)."""
    result = client.call_raw(
        "tk_circuit_audit_electrical",
        {"netlist": OVERCURRENT_NETLIST, "supply_voltage": 5.0},
        timeout=90,
    )
    payload = payload_of(result)
    findings = payload.get("findings") or []
    rules = {str(f.get("rule", "")) for f in findings}
    flagged = {"led_without_resistor", "led_overcurrent"} & rules
    severe = [f for f in findings if str(f.get("severity", "")).lower() in ("error", "warning")]
    ok = bool(flagged) and bool(severe)
    record(
        "overcurrent_led",
        ok,
        f"rules={sorted(rules)} severity_ok={bool(severe)} "
        f"message={(severe[0]['message'] if severe else text_of(result))[:200]}",
    )


def case_compile_error(client: McpClient) -> None:
    """A sketch with a missing semicolon must surface AVR-GCC's message."""
    result = client.call_raw(
        "tk_circuit_code_and_sim",
        {"action": "start", "code": BROKEN_SKETCH},
        timeout=180,
    )
    payload = payload_of(result)
    status = str(payload.get("compile_status", "")).lower()
    error_text = str(payload.get("compile_error") or payload.get("error") or "")
    caught = status == "error" and bool(error_text.strip())
    # Tinkercad can leave the simulation panel inaccessible after reload. In
    # that case `unknown` is explicitly a blocker, not a successful negative test.
    print(
        f"[{'PASS' if caught else 'BLOCKED'}] syntax_error_compile: "
        f"compile_status={status!r} error_len={len(error_text)} "
        f"error={error_text.strip()[:220]!r}",
        flush=True,
    )
    if caught:
        results.append(("syntax_error_compile", "PASS", error_text.strip()[:220]))
    else:
        results.append(("syntax_error_compile", "BLOCKED", f"compile_status={status!r}; no AVR-GCC text"))
        # Blocked means environment/UI did not expose the required evidence.
        # Do not report this as passed; the final summary returns nonzero.

    # Always leave the design compiling again.
    try:
        restored = client.call("tk_circuit_code_and_sim", {"action": "set_code", "code": GOOD_SKETCH}, timeout=120)
        record("restore_sketch", bool(restored.get("ok")), f"ok={restored.get('ok')} steps={restored.get('steps')}")
    except McpError as err:
        record("restore_sketch", False, str(err)[:300])
    try:
        stopped = client.call("tk_circuit_code_and_sim", {"action": "stop"}, timeout=120)
        record("stop_simulation", bool(stopped.get("stopped")), f"stopped={stopped.get('stopped')}")
    except McpError as err:
        record("stop_simulation", False, str(err)[:300])


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=DEFAULT_PORT)
    parser.add_argument("--exe", default=pathlib.Path(DEFAULT_EXE).as_posix())
    args = parser.parse_args()

    client = McpClient(args.exe)
    try:
        client.initialize()
        attached = client.call("tk_session_attach", {"port": args.port}, timeout=90)
        record(
            "attach",
            bool(attached.get("circuits_ready")),
            f"circuits_ready={attached.get('circuits_ready')} url={attached.get('url')}",
        )
        netlist = client.call("tk_circuit_read_netlist", {}, timeout=120)
        record(
            "read_netlist",
            bool(netlist.get("components") is not None),
            f"components={len(netlist.get('components') or [])} wires={len(netlist.get('wires') or [])}",
        )

        case_invalid_pin(client, netlist)
        case_overcurrent(client)
        case_compile_error(client)
    except McpError as err:
        record("fatal", False, str(err)[:400])
    finally:
        client.close()

    failed = [(name, state) for name, state, _ in results if state != "PASS"]
    passed = len(results) - len(failed)
    print("\n=== summary ===")
    for name, state, _ in results:
        print(f"{state:7} {name}")
    print(f"\n{passed}/{len(results)} checks passed; {len(failed)} failed or blocked")
    return 0 if not failed else 1


if __name__ == "__main__":
    raise SystemExit(main())
