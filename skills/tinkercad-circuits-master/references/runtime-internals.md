# Tinkercad Circuits runtime internals

Load this only when the seven tools cannot answer the question and you must probe the live editor directly over CDP (`Runtime.evaluate`) — for example while extending `js/bridge.js`.

## Editor handles

- `window.circuit_editor.circuitEditor` (in probes called `ce`) is the circuit editor instance.
- Code panel: `ce.codePanel` (`cp`) exposes `mode` (`"Text"` / blocks), `code_editor` (the live CodeMirror instance), `isSimulating`, `errorVisible`, `$error`, and `showSerial(true)` to open the Serial Monitor.
- Devices: reachable through the editor's circuit data (`ce.data.devices`), each with an id, display name, `pins[]` (each pin has an `id` and a human label), and `properties` (including `Code` for programmable parts).
- Wires: `ce.root.circuit.wires` behaves like a `HashSet` — iterate with `forEach`, count with `size`, read each entry with `wire.getData()`. On that object `begin`, `end`, and `color` are **functions**, so read them by calling; property access returns a function source string.

## Pin identity

A terminal reference is a six-field composite: `pmid_sdid_spid_ppid_sppid_bbid`. Fields can be `null`; render a null as the literal string `null` when building the key, then join with underscores. The resulting key only means something when matched against a device's `pins[].id`; if nothing matches, fall back to the pin's display name. Do not assume the numeric prefixes identify a device on their own.

## CDP probe rules

- Never return a raw editor object from `Runtime.evaluate`. These objects are circular and CDP rejects the result with `Object reference chain is too long`. Build an explicit object of primitives and short arrays (names, ids, counts, booleans).
- Distinguish "the value is there" from "the shape is what I assumed": print `typeof` alongside values before writing logic against them.
- The editor creates a wire from two pin **clicks** (source pin, then target pin), not from a continuous drag. To probe wiring without dirtying the user's design, click the pair and undo with Ctrl+Z; confirm `wires.size` returns to its previous value.
- After opening the Serial Monitor with `showSerial(true)`, read the panel text; that text is the same channel `tk_circuit_code_and_sim` reports as `serial`.
- Keep probe scripts in a scratch directory, not in the user's circuit project, and re-probe after any Tinkercad UI change rather than trusting an old selector.
