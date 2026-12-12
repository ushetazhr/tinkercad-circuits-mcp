---
name: tinkercad-circuits-master
description: Use when driving Tinkercad Circuits through the tk-mcp server.
version: 0.4.0
author: ushetazhr (Usheta Andi Kumala)
source_repository: https://github.com/ushetazhr/tinkercad-circuits-mcp
license: MIT
platforms: [windows]
metadata:
  hermes:
    tags: [tinkercad, circuits, arduino, mcp, electronics]
    related_skills: []
---

# Tinkercad Circuits Master

Use the `tk-mcp` MCP server to inspect and operate a live Tinkercad Circuits editor. This guide covers its seven tools, safe call order, parameter shapes, and current runtime limits. Circuit layout and connectivity are real editor state; never infer a wire from a plan alone.

## When to Use

- The user asks to inspect, wire, audit, code, or simulate a Tinkercad Circuits circuit.
- A Chrome tab is open on a Tinkercad Circuits design and the `tk-mcp` MCP server is available.
- The task needs a verifiable circuit netlist, electrical linter, Arduino sketch, serial output, or screenshot.

Do not use for Tinkercad 3D designs or Codeblocks.

## Prerequisites

- Windows with Chrome and Tinkercad Circuits login available.
- Build `tk-mcp` from the Rust project if its release binary is missing. Source: `D:/HERMES/01_CODING/tools-utilitas/tinkercad-mcp` (canonical repo: https://github.com/ushetazhr/tinkercad-circuits-mcp).
- The MCP server is configured in Hermes. Start/attach to the target Chrome debugging port, normally `9222`.
- A circuit editor is open. Code/simulation actions require a programmable component, such as Arduino Uno R3.

## Seven Tools

| Tool | Purpose | Use |
|---|---|---|
| `tk_session_attach` | Attach to or launch Chrome; confirm Tinkercad Circuits mode and canvas geometry. | First call. Pass `port` for a live Chrome port. |
| `tk_inspect_canvas` | Capture the canvas as PNG and return editor state/errors. | Use before/after mutations; save the image content as evidence. |
| `tk_circuit_read_netlist` | Read components, properties, pins, screen coordinates and wires. | Resolve exact component IDs/pin labels before wiring. |
| `tk_circuit_spawn_and_set` | Place a catalog component and set value/rotation/label. | Use only when needed; coordinates are CSS pixels relative to canvas top-left. |
| `tk_circuit_auto_wire` | Plan orthogonal A* routes and click live pins to make wires. | Dry-run first; then execute, reread netlist and check each endpoint. |
| `tk_circuit_audit_electrical` | Static electrical lint from supplied netlist or attached circuit. | Check errors and warnings; current LED overcurrent threshold defaults to 25 mA. |
| `tk_circuit_code_and_sim` | Set C++ code, start/stop simulator, exchange Serial Monitor text, report errors/status. | Requires an Arduino or other programmable device. |

## Procedure

1. **Confirm target, then attach.** Before attaching or mutating, verify the specific CDP tab is the intended circuit; for a disposable test, confirm it is the newly opened blank editor, not just any Tinkercad page. If multiple candidates exist or the intended tab cannot be identified uniquely, do not guess or attach to the first match—pause and ask the user to open/identify the target. Then call `tk_session_attach` with `{"port":9222}` (or the user's actual CDP port). Require `circuits_ready: true`, but do not treat that flag alone as proof that the correct tab was selected.
2. **Inspect.** Call `tk_inspect_canvas` and `tk_circuit_read_netlist`. Resolve unique IDs and exact pin names from returned data. Re-read the netlist after viewport/layout changes because coordinates are CSS pixels and can change with zoom/pan.
3. **Spawn only missing parts.** `tk_circuit_spawn_and_set` accepts `type`, `x`, `y`, optional `value`, `rotation`, `color`, and `label`. Check `verified: true`; do not guess at part IDs or coordinates.
4. **Wire safely.** Call `tk_circuit_auto_wire` first with `connections` and `dry_run:true`. Each connection has `from` and `to` in `componentId.pinName` form; optionally use `color`, `cell_px` (default 8), and `clearance_px` (default 4). Review `planned`, `skipped`, and `problems`. If acceptable, repeat without `dry_run` to actuate and verify. Then call `tk_circuit_read_netlist` again and confirm endpoint pairs and wire count. A successful route plan is not proof of a physical connection.
5. **Audit.** Call `tk_circuit_audit_electrical` with no arguments for the attached live circuit, or pass a netlist to audit offline. Require zero `error` findings for a pass. Review `warning` findings too; an unconnected Arduino analog input may be reported as floating even when unrelated to a Blink sketch.
6. **Set code.** For C++/Arduino, call `tk_circuit_code_and_sim` with `{"action":"set_code","code":"..."}`. The bridge switches Code mode to Text, prefers the editor's own `cel.setCode()` (it resets the ShareJS dirty flag and syncs model + ShareJS + CodeMirror so Start recompiles), falls back to CodeMirror `setValue()` only when `setCode` is unavailable, and verifies the device model's `Code` property. The injection result reports the path actually used (`mode:"cel.setCode"` vs `"setValue"`; typing via CDP `Input.insertText` is tried first). Require `injection.ok:true` and `mode:"Text"`.
7. **Start and check.** Call `{"action":"start"}` (or include code to inject then start). The tool reports `compile_status`, `compiled`, `compile_error`, `simulator_started`, `simulator_running`, `serial`, and status. `compile_status` is `error` only when Tinkercad shows an error panel, `success` only with positive evidence the simulator really started, or `unknown` otherwise. Never treat an empty compile-error field as success. Confirm a Serial marker (e.g. `CIRCUIT_OK`) separately.
8. **Snapshot.** Call `tk_inspect_canvas` while the simulator is running and save its `image` content to an evidence file. The screenshot is a separate visual check; it does not prove code compilation or electrical connectivity by itself.
9. **Stop.** Call `tk_circuit_code_and_sim` with `{"action":"stop"}` and require `stopped:true` unless the user explicitly asked to leave simulation running.
10. **Report evidence precisely.** Separate netlist, audit, compile, serial, screenshot, and stop results. Say which stage failed; do not turn a dry-run into a successful live wiring claim.

## Quick Reference

```json
{"port":9222}
```

```json
{"connections":[{"from":"ARDUINO_ID.D13","to":"RESISTOR_ID.Terminal 2"}],"dry_run":true}
```

```json
{"action":"set_code","code":"void setup(){ Serial.begin(9600); Serial.println(\"CIRCUIT_OK\"); }\nvoid loop(){ delay(500); }"}
```

```json
{"action":"start"}
{"action":"serial_read"}
{"action":"serial_write","input":"hello"}
{"action":"stop"}
```

## Pitfalls

- **Wire data is versioned and nested.** Tinkercad stores terminal refs in `wire.getData().begin/end` with fields `pmid`, `sdid`, `spid`, `ppid`, `sppid`, and `bbid`. Preserve explicit `null` in composite IDs; calling the instance-level `wire.begin()`/`end()` accessors can yield a versioned getter rather than the terminal.
- **The live canvas and Serial Monitor are different evidence channels.** A Serial string may print while the external LED has no complete path. Inspect both netlist endpoints and the screenshot.
- **A planned route is not a wire.** Only a fresh netlist read that contains the exact requested endpoint pair verifies a wire; treat live status as incomplete until every requested pair matches. Never describe a partial chain (resistor→anode only) as the requested loop.
- **Do not repeat a failing live mutation on a user's circuit.** Record the last netlist, screenshot and exact failed pair; use a disposable circuit for another attempt.
- **Damage/overload detection is heuristic.** Tinkercad has no documented damaged-component API. `damage.checked` lists the channels scanned (device model keys, visible DOM class/labels, serial buffer); `damaged:false` is not an electrical guarantee.
- **Compile state is not the same as simulator state.** The Code panel sets an optimistic simulating flag before AVR-GCC finishes, and its error panel keeps stale text from an earlier failed run. Gate any reported compile error on `errorVisible` (never on panel text merely being present), poll the real `simulator_running` flag until it turns true or you time out, and require actual Serial output as positive runtime evidence. An absent error field proves nothing.
- **A syntax-error negative test on an already-compiled Arduino proves nothing.** If the device was compiled successfully once, a broken sketch injected via plain `cm.setValue()` (no dirty flag) or failed typing makes Start silently re-run the cached binary: you will see a fresh `CIRCUIT_OK` stream and a false `compile_status: success` while `errorVisible` stays false. Live-verified 2026-12-12 (bridge v19). The valid negative test uses a fresh, never-compiled Arduino plus `cel.setCode` injection: require `compile_status:"error"`, `compiled:false`, `simulator_running:false`, `errorVisible:true` and real avr-g++ text. Remember also that after any start/error the visual code panel redraws to the default Blink template, so `code_head`/model `Code` + error-panel text + the screenshot banner are the source of truth, never the editor text in a screenshot.
- **A pin under an existing wire is not clickable at its centre.** Once an earlier wire crosses a pin hole (e.g. Resistor→LED Anode covering the Cathode hole), `elementsFromPoint(centre)` tops with `path.wire-segment` and the click selects that wire instead of arming placement; the effective landing point is a few px above the centre on the leg's hit line (LED Cathode centre y=317.16 → effective y≈313). `tk_circuit_auto_wire` now probes candidate points via bridge `probePinClickPoints()` (grid search for a stack with no wire-segment above the pin element) plus a 300 ms hover dwell before press — do not reintroduce bare centre clicks or 140 ms dwells. Also never delete many wires at once via Ctrl+A+Delete: the editor renderer can hang the whole tab (CDP goes silent on the page session while HTTP `/json/*` still answers). Delete one wire at a time (segment click → CDP Delete).
- **Tinkercad internals are private and can change.** If CodeMirror, serial handlers, or wire accessors disappear, run `tk_inspect_canvas` and `tk_circuit_read_netlist`; fail closed rather than writing guessed model data.
- **Bump the bridge `VERSION` on every `js/bridge.js` edit.** The injected script is guarded by a version check, so an already-open tab keeps running the old bridge and every fix looks like it failed. Bump the constant, reload the tab, and confirm the reported version before believing any live result.
- **Negative live tests must be isolated and evidence-based.** For an invalid pin, use `dry_run:true`, expect a successful tool envelope with non-empty `problems`, check the unknown pin plus available-pin hint, and verify `planned` is empty; `isError:true` is not required for planner validation failures. For a dangerous no-resistor LED path, supply a synthetic offline netlist to `tk_circuit_audit_electrical` rather than wiring 5V directly on a user's circuit; require `led_without_resistor` or `led_overcurrent` plus `error`/`warning` severity. For a compile-negative test, inject a known syntax error only into a disposable/authorized test circuit, then require `compile_status:"error"` and actual AVR-GCC text. `unknown`, missing panel text, or stale serial output means blocked/inconclusive, never passed.
- **Treat refresh/reattach as a new runtime.** The page bridge is private and may be lost or stale after a reload. Recheck the circuit editor, Code panel, simulator button, and live netlist before interpreting tool state. If code injection works but simulator state never advances and no compiler diagnostic appears, stop live mutations, report `compile_status:"unknown"`, and ask for a fresh active editor session; do not infer results from old Serial Monitor content.
- **Fail fast on CDP closure.** A tab close/refresh should fail pending calls with `CdpClosed`; a timeout is distinct and bounded. The MCP process writes tracing only to stderr, leaving stdout for JSON-RPC, and must never log Autodesk cookies or session tokens.
- **`pick_target` must recognize `/things/<id>/editel`.** Attach's editor detection matches title prefixes and `/circuits/design|/circuits/editor` paths; a real editor URL is `/things/<id>/editel?...`, so without an explicit `(url.contains("/things/") && url.contains("/editel"))` clause attach lands on the dashboard tab (profile with dashboard + editor both open). Also remember the attach reuse path returns the cached session snapshot without re-picking — after fixing this, kill and rebuild `tk-mcp.exe`, then attach fresh to prove the editor is selected.
- **Removing components for cleanup:** enumerate devices exactly like the bridge's `entries()` helper (keys+values), then call `device.remove()` per device and `wire.remove()` per wire, one at a time with a short pause between calls; verify with a fresh netlist read (`components: []`, `wires: 0`). `devices.get(key)` does NOT work for lookup (no such keyed map), and batching many removals into one async evaluate can time out the CDP client even though the removals actually landed — always verify state after a timeout instead of assuming failure. The model path is `window.circuit_editor.data.devices` / `.wires` (falling back to `root.circuit[name]`); `root.circuit.data` does not exist. For CDP scratch cleanup scripts, copy the bridge's `entries()`/`collection()` helpers verbatim rather than guessing the path.
- **`set_code` can report success while the compiled property is duplicated.** Live-verified 2026-12-12: injection reported `mode:"cel.setCode"`, `model:synced-by-editor`, stored 189 chars, yet compile failed with `redefinition of 'void setup()'/'void loop()'` because the device `Code` property held the sketch twice (378 chars) while CodeMirror held it once (189). If start fails with redefinition errors but `code_head` looks right, do not trust the injection verdict: re-inject `set_code` once more (a clean `cel.setCode` narrowed the property to exactly the intended sketch, setup-count 1) and start again. Prefer verifying the property itself (length + one `setup`/`loop` each) before start when a scratch probe is available.
- **`spawn_and_set` is idempotent for an existing type.** Spawning "Arduino Uno R3" when one is already on the canvas returns the existing device (`reused_existing: true`), not a fresh one. For the fresh-Arduino negative test you must first empty the disposable tab (a truly empty netlist), then spawn — never assume a second spawn produced a new, never-compiled device.

## Verification

A workflow passes only when its actual criteria are present:

- Attach: `circuits_ready:true`.
- Wiring: the post-action netlist contains each requested connection; `failures` is empty.
- Audit: no `severity:"error"` findings; warnings are disclosed.
- Code: `injection.ok:true` and model `Code` matches the intended source.
- Simulation: `compile_status:"success"`, `compiled:true`, `simulator_started:true`; a hidden/missing error panel alone must never count as success.
- Serial: expected marker occurs in `serial.text` or `serial.lines`.
- Screenshot: a real PNG image block is saved and can be inspected.
- Stop: `stopped:true` after the stop action.
- A stage that was not executed (e.g. `--skip-wire` in `scripts/e2e_live.py`) is reported as `skipped`, never as a pass. A skipped check is not evidence.

## Deep References

- `references/runtime-internals.md` — live editor model/DOM internals, composite pin IDs, CDP probe recipes. Load only when the shipped tools cannot answer the question.
- `references/build-and-verify.md` — Windows toolchain commands to build tk-mcp and run the full test/smoke/verify gate when you change the server itself.
