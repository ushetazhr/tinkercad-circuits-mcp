# tk-mcp — delivery notes

Status: **v1.0.0 shipped** — 7 tools, full automated gate green.

- Build: `cargo build` exit 0
- Test: 89 unit + 3 code_and_sim + 10 integration + 1 watermark, 0 failed
- Clippy: `--all-targets -- -D warnings` clean
- Smoke: `scripts/mcp_smoke.sh` OK — initialize + tools/list, 7 tools, schemas valid
- Release binary: `tk-mcp.exe` (Windows, ~1.97 MB) with ownership credit on stderr
  (`tk-mcp by ushetazhr - https://github.com/ushetazhr/tinkercad-circuits-mcp`)
- Verified live against a disposable Tinkercad Circuits tab:
  attach recognized the real editor URL (`/things/<id>/editel`), netlist/audit/
  code+sim paths exercised with evidence checks (planned route != physical wire,
  compile success requires positive simulator evidence + Serial marker).
- No Autodesk cookies/tokens are ever logged; stdout stays pure JSON-RPC.

Public repo: https://github.com/ushetazhr/tinkercad-circuits-mcp
