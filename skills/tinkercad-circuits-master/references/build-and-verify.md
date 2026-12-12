# Building and verifying tk-mcp (Windows)

Repo: `D:/HERMES/01_CODING/tools-utilitas/tinkercad-mcp`. It is not a git repo, so nothing here relies on branches or commits.

## Toolchain environment

Export these in every shell that runs cargo. A background shell does not inherit them, and the Rust toolchain fails with `cargo: command not found` without them:

```bash
export RUSTUP_HOME='D:/HERMES/_SYSTEM/rust/rustup'
export CARGO_HOME='D:/HERMES/_SYSTEM/rust/cargo'
export CARGO_TARGET_DIR='D:/HERMES/_SYSTEM/cargo-target'
export PATH='D:/HERMES/_SYSTEM/rust/cargo/bin:D:/HERMES/_SYSTEM/mingw/mingw64/bin:'"$PATH"
```

The WinLibs mingw `bin` must be on `PATH` because the raw-dylib import library step invokes `as.exe` through `dlltool`.

## Gate

Run from the repo directory, in this order, and stop at the first failure:

```bash
cargo test
cargo build --release
TK_MCP_EXE='D:/HERMES/_SYSTEM/cargo-target/release/tk-mcp.exe' bash scripts/mcp_smoke.sh
stat -c '%s bytes %y %n' 'D:/HERMES/_SYSTEM/cargo-target/release/tk-mcp.exe'
```

The smoke script must report seven tools with valid schemas. Report the release binary size and timestamp rather than assuming the build produced a new artifact.

## hermes verify

`hermes verify` needs the same environment. Launch it through Python so Windows shell quoting cannot mangle the executable path:

```bash
python -c "import os,subprocess,shutil; env=os.environ.copy(); env.update(RUSTUP_HOME=r'D:\HERMES\_SYSTEM\rust\rustup', CARGO_HOME=r'D:\HERMES\_SYSTEM\rust\cargo', CARGO_TARGET_DIR=r'D:\HERMES\_SYSTEM\cargo-target', PATH=r'D:\HERMES\_SYSTEM\rust\cargo\bin;D:\HERMES\_SYSTEM\mingw\mingw64\bin;C:\Windows\System32;C:\Windows'); exe=shutil.which('hermes') or r'C:\Users\Usheta andi kumala\AppData\Local\hermes\hermes-agent\.hermes\bin\hermes.EXE'; p=subprocess.run([exe,'verify','--json',r'D:\HERMES\01_CODING\tools-utilitas\tinkercad-mcp'],env=env,text=True); print(p.returncode)"
```

A pass is `"ok": true` with every phase reporting `exitCode: 0` (build, test, smoke). Verification warnings about the Hermes installation itself (source update, venv out of sync with `uv.lock`) are separate from the project gate: report them, do not treat them as a tk-mcp failure.

## Live end-to-end harness

`scripts/e2e_live.py` drives a real MCP stdio session: attach → netlist → auto-wire (dry run, then real) → audit → code/sim → serial → screenshot → stop. It accepts `--skip-wire` and `--keep-running`; a skipped stage must surface as `skipped` in its summary, never as a pass. Run it only after the unit/smoke gate is green, and keep its log plus the screenshot path as the evidence you cite.
