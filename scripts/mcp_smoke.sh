#!/usr/bin/env bash
# Readiness check for a stdio MCP server: there is no HTTP port to poll, so the
# check is a real handshake — initialize, then tools/list — against the built exe.
set -euo pipefail

exe="${TK_MCP_EXE:-${CARGO_TARGET_DIR:-$PWD/target}/debug/tk-mcp.exe}"
[ -x "$exe" ] || { echo "smoke: missing $exe (run cargo build)"; exit 1; }

out=$(
  {
    printf '%s\n' \
      '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"0"}}}' \
      '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
      '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
    sleep 3
  } | timeout 30 "$exe" 2>/dev/null
)

fail() { echo "smoke: FAIL - $1"; echo "$out" | head -c 600; exit 1; }
grep -q '"name":"tk-mcp"' <<<"$out" || fail "serverInfo missing"

tmp_out=$(mktemp)
printf '%s' "$out" >"$tmp_out"
# mktemp hands back an MSYS path (/tmp/...); the validator runs under native
# Windows python, which needs a drive-letter path.
tmp_win=$(cygpath -w "$tmp_out" 2>/dev/null || echo "$tmp_out")
validate=$(python - "$tmp_win" <<'PY'
import json
import sys

EXPECTED = [
    "tk_session_attach",
    "tk_inspect_canvas",
    "tk_circuit_read_netlist",
    "tk_circuit_spawn_and_set",
    "tk_circuit_auto_wire",
    "tk_circuit_audit_electrical",
    "tk_circuit_code_and_sim",
]

raw = open(sys.argv[1], encoding="utf-8", errors="replace").read()
payload = None
for line in raw.splitlines():
    line = line.strip()
    if not line.startswith("{"):
        continue
    try:
        message = json.loads(line)
    except json.JSONDecodeError:
        continue
    if message.get("id") == 2 and "result" in message:
        payload = message["result"]
if payload is None:
    print("FAIL: no tools/list response with id=2")
    sys.exit(1)

tools = {tool["name"]: tool for tool in payload.get("tools", [])}
missing = [name for name in EXPECTED if name not in tools]
if missing:
    print(f"FAIL: tools not listed: {', '.join(missing)}")
    sys.exit(1)
if len(tools) != len(EXPECTED):
    extra = sorted(set(tools) - set(EXPECTED))
    print(f"FAIL: expected exactly {len(EXPECTED)} tools, got {len(tools)} (extra: {extra})")
    sys.exit(1)

problems = []
for name, tool in tools.items():
    if len(tool.get("description") or "") < 40:
        problems.append(f"{name}: description too short")
    schema = tool.get("inputSchema") or {}
    if schema.get("type") != "object":
        problems.append(f"{name}: inputSchema.type must be 'object'")
    properties = schema.get("properties") or {}
    if not isinstance(properties, dict):
        problems.append(f"{name}: inputSchema.properties must be an object")
        continue
    for required in schema.get("required") or []:
        if required not in properties:
            problems.append(f"{name}: required '{required}' missing from properties")


def props(name):
    return tools[name].get("inputSchema", {}).get("properties", {})


def require(name, *fields):
    have = props(name)
    for field in fields:
        if field not in have:
            problems.append(f"{name}: missing parameter '{field}'")


def require_enum(name, field, values):
    schema = tools[name].get("inputSchema", {})
    spec = (schema.get("properties") or {}).get(field) or {}
    ref = spec.get("$ref")
    if isinstance(ref, str) and ref.startswith("#/$defs/"):
        spec = (schema.get("$defs") or {}).get(ref.split("/")[-1]) or {}
    variants = list(spec.get("enum") or [])
    for option in spec.get("oneOf") or []:
        if isinstance(option, dict) and "const" in option:
            variants.append(option["const"])
    for value in values:
        if value not in variants:
            problems.append(f"{name}.{field}: enum missing '{value}'")


require("tk_session_attach", "port", "reuse")
require("tk_inspect_canvas", "canvas_only", "max_px")
require("tk_circuit_spawn_and_set", "type", "x", "y", "rotation", "value", "color", "label")
require("tk_circuit_auto_wire", "connections", "cell_px", "clearance_px", "color", "dry_run")
require("tk_circuit_audit_electrical", "netlist", "supply_voltage", "max_current_ma", "led_forward_voltage")
require("tk_circuit_code_and_sim", "action", "code", "input")
require_enum(
    "tk_circuit_code_and_sim",
    "action",
    ["status", "set_code", "start", "stop", "serial_read", "serial_write"],
)
if "connections" not in (tools["tk_circuit_auto_wire"].get("inputSchema", {}).get("required") or []):
    problems.append("tk_circuit_auto_wire: 'connections' must be required")
for field in ("type", "x", "y"):
    if field not in (tools["tk_circuit_spawn_and_set"].get("inputSchema", {}).get("required") or []):
        problems.append(f"tk_circuit_spawn_and_set: '{field}' must be required")

if problems:
    for problem in problems:
        print(f"FAIL: {problem}")
    sys.exit(1)

print(f"OK: initialize + tools/list; {len(tools)} tools, schemas valid")
PY
)

case "$validate" in
  OK:*) echo "smoke: $validate"; rm -f "$tmp_out" ;;
  *) echo "smoke: FAIL - ${validate:-validator produced no output}"; rm -f "$tmp_out"; exit 1 ;;
esac
