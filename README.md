# tk-mcp — Tinkercad Circuits Master MCP Server

[![Release](https://img.shields.io/github/v/release/ushetazhr/tinkercad-circuits-mcp?label=release&color=blue)](https://github.com/ushetazhr/tinkercad-circuits-mcp/releases/tag/v1.0.0)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
![Language](https://img.shields.io/badge/language-Rust-orange)
![Tests](https://img.shields.io/badge/tests-102%20passed-brightgreen)

Rust MCP server (stdio) yang mengontrol **Tinkercad Circuits** lewat CDP (Chrome 158) +
bridge JS internal + logika elektronika di Rust.

> **Author:** ushetazhr · **Repo:** https://github.com/ushetazhr/tinkercad-circuits-mcp · **Lisensi:** MIT (lihat `LICENSE`). Binary `tk-mcp.exe` mencetak baris kredit `tk-mcp by ushetazhr - https://github.com/ushetazhr/tinkercad-circuits-mcp` ke `stderr` saat start (JSON-RPC di `stdout` tetap murni).

Status: **Fase 0–3 selesai** — 7 tool, 89 unit test + 3 schema test + 10 integration test + 1 watermark test,
`cargo clippy --all-targets -- -D warnings` bersih, binary rilis **~1.97 MB**
(`opt-level="z"`, `lto=true`, `codegen-units=1`, `panic="abort"`, `strip=true`).

## Instalasi Cepat (tanpa build Rust)

Cara termudah: pakai binary dari halaman [Releases](https://github.com/ushetazhr/tinkercad-circuits-mcp/releases) — tidak perlu Rust/MinGW.

1. Unduh `tinkercad-mcp-share.zip` (atau `tk-mcp.exe` saja) dari release `v1.0.0`, lalu ekstrak ke folder pilihanmu, misalnya `C:\tools\tinkercad-mcp\`. Isinya: `bin\tk-mcp.exe`, `skills\`, `source\`, `CARA_PAKAI.md`.
2. Salin skill ke Hermes:

   ```powershell
   # <HERMES_HOME>: cek dengan `hermes config path` (umumnya %LOCALAPPDATA%\hermes)
   Copy-Item -Recurse .\skills\tinkercad-circuits-master <HERMES_HOME>\skills\
   ```

   Bila Hermes-mu memakai `skills.external_dirs` (mis. `<SKILLS_DIR>`), salin ke folder pertama di daftar itu.
3. Daftarkan MCP server di `config.yaml` Hermes:

   ```yaml
   mcp_servers:
     tinkercad:
       command: 'C:\tools\tinkercad-mcp\bin\tk-mcp.exe'
       args: []
       enabled: true
   ```

   Mulai sesi Hermes baru (atau `/reload-mcp`), lalu verifikasi: `hermes mcp test tinkercad` → harus `Connected`, 7 tools ditemukan.
4. Buka Chrome khusus debug (profil terpisah — jangan profil harian), login Autodesk dengan akunmu sendiri:

   ```powershell
   Start-Process 'C:\Program Files\Google\Chrome\Application\chrome.exe' `
     -ArgumentList '--user-data-dir=C:\tools\tinkercad-mcp\chrome-profile','--remote-debugging-port=9222','https://www.tinkercad.com/'
   ```

   Login → Dashboard → **Circuits** → **Create new Circuit**.
5. Prompt tes pertama di Hermes:

   > Lampirkan Chrome debug di port 9222, lalu inspect canvas dan baca netlist-nya.

   Ke-7 tool yang harus bisa dipanggil: `tk_session_attach`, `tk_inspect_canvas`, `tk_circuit_read_netlist`, `tk_circuit_spawn_and_set`, `tk_circuit_auto_wire`, `tk_circuit_audit_electrical`, `tk_circuit_code_and_sim`.

Catatan: sesi login Autodesk hanya tersimpan di profil Chrome di atas — jangan dibagikan atau di-commit (folder profil itu sudah masuk `.gitignore`).

## Prasyarat (hanya untuk build dari source)

- Chrome terpasang (auto-detect). Profil terdedikasi: `<CHROME_PROFILE_DIR>`
  (login Autodesk sekali di profil ini, sesi awet).
- Toolchain Rust: `stable-x86_64-pc-windows-gnu`, `RUSTUP_HOME`/`CARGO_HOME` di `<RUST_HOME>`.
- MinGW-w64 binutils di `<MINGW_BIN>` **wajib** ada di `PATH`:
  `windows-link` memakai `raw-dylib`, jadi rustc memanggil `dlltool`, yang butuh `as`.
  Toolchain Rust hanya membawa `dlltool` tanpa assembler.

## Build

```bash
export RUSTUP_HOME="<RUST_HOME>/rustup"
export CARGO_HOME="<RUST_HOME>/cargo"
export PATH="/d/HERMES/_SYSTEM/mingw/mingw64/bin:/d/HERMES/_SYSTEM/rust/cargo/bin:$PATH"
cargo build --release
```

Binary: `<CARGO_TARGET_DIR>\release\tk-mcp.exe`
(`opt-level=z` + LTO + strip).

## Test

```bash
cargo clippy --all-targets -- -D warnings   # wajib bersih (CI gate)
cargo test                                  # 89 unit + 3 schema + 10 integration + 1 watermark
TK_MCP_EXE="<CARGO_TARGET_DIR>/release/tk-mcp.exe" bash scripts/mcp_smoke.sh
```

Integration test memakai WebSocket CDP palsu (termasuk kasus **socket ditutup mendadak**
untuk membuktikan tidak ada hang) dan Job Object kill untuk proses anak.

## Login Autodesk (sekali saja)

Chrome yang diluncurkan tool hidup selama sesi MCP (Job Object mematikannya saat server
berhenti). Untuk login tanpa kehilangan sesi browser:

```powershell
Start-Process 'C:\Program Files\Google\Chrome\Application\chrome.exe' `
  -ArgumentList '--user-data-dir=<CHROME_PROFILE_DIR>','--remote-debugging-port=9222'
```

1. Login / daftar Autodesk di jendela itu (profil menyimpan sesi).
2. Dashboard → **Circuits** → **Create new Circuit**.
3. Panggil `tk_session_attach` dengan `{"port": 9222}` — mode attach, browser tidak
   diambil alih, jadi tetap hidup setelah server berhenti.

Tanpa `port`, tool meluncurkan Chrome sendiri di port 9222 (atau port bebas bila sibuk).

## Daftar Tool (7)

| Tool | Status | Fungsi |
|---|---|---|
| `tk_session_attach` | ✅ Fase 1 | Launch/attach Chrome, deteksi mode Circuits, probe bridge |
| `tk_inspect_canvas` | ✅ Fase 1 | Screenshot `ImageContent` + state editor (mode, judul, URL, bridge probe) |
| `tk_circuit_read_netlist` | ✅ Fase 2 | Netlist: komponen, pin coords, kabel |
| `tk_circuit_spawn_and_set` | ✅ Fase 2 | Spawn komponen + set nilai/rotasi |
| `tk_circuit_auto_wire` | ✅ Implemented · live E2E partial | A* ortogonal anti-tabrakan + breadboard awareness + warna per peran. Tool drew/verifiably netlisted D13→R and R→LED Anode; Cathode→GND still failed live verification. |
| `tk_circuit_audit_electrical` | ✅ Fase 3A | Static linter (Ohm, polaritas, short, floating, level logika) |
| `tk_circuit_code_and_sim` | ✅ Fase 3B | Code panel (Text/C++), injeksi kode, start/stop simulasi, Serial Monitor, error AVR-GCC |

### `tk_circuit_code_and_sim`

Menguasai panel **Code** dan simulator. `action` wajib salah satu dari:

| `action` | Argumen lain | Yang dilakukan |
|---|---|---|
| `status` | — | Mode panel (Blocks/Text), `text_editor_visible`, `error_visible`, `simulating`, panjang kode, isi error, isi Serial Monitor, heuristik komponen rusak |
| `set_code` | `code` | Pindah panel ke mode **Text**, tulis sumber ke instance CodeMirror, lalu verifikasi properti `Code` milik model device (nilai yang benar-benar dikompilasi AVR-GCC) dan perbaiki bila editor tidak sinkron |
| `start` | `code` (opsional) | Opsional injeksi kode lebih dulu, klik **Start Simulation**, tunggu status simulator/error hingga 12 s: `compile_status=error` + teks error AVR-GCC bila panel error muncul; `success` hanya dengan bukti simulator benar-benar mulai; selain itu `unknown` (bukan sukses implisit) |
| `stop` | — | Klik **Stop Simulation**, tunggu sampai state berhenti |
| `serial_read` | — | Kembalikan buffer Serial Monitor (`text`, `lines`, `line_count`) |
| `serial_write` | `input` | Buka Serial Monitor bila tertutup, isi `$serialInput`, kirim lewat handler `codePanel.serialSend()` milik Tinkercad |

Catatan desain:

- **Injeksi langsung, bukan ketikan.** Mengetik karakter per karakter lewat CDP dirusak
  auto-indent CodeMirror. Bridge memanggil `codeMirror.setValue()` lalu membaca ulang
  netlist: langkah yang dijalankan dilaporkan di `steps`
  (`panel:mode=Text`, `editor:setValue`, `model:synced-by-editor` atau `model:setProperty`).
- **`ok` hanya true bila model ikut berubah.** Kalau editor berubah tetapi properti `Code`
  tidak, tool mengembalikan `ok:false` dan tidak menyalakan simulasi.
- **Error kompilasi** dibaca dari `codePanel.$error` (`.js-code_editor__error__content`),
  jadi pesan AVR-GCC asli Tinkercad yang dikembalikan saat panel error muncul. Pada sesi live yang diuji setelah refresh/reattach, CodeMirror menerima injeksi tetapi state simulator tidak bergerak dan pesan AVR-GCC tidak tersedia; server mengembalikan `compile_status:"unknown"`. Jangan menyimpulkan sukses dari panel error kosong atau output Serial lama. Ulangi setelah UI editor hidup dan laporkan uji syntax-error sebagai terblokir sampai pesan AVR-GCC aktual terlihat.
- **Deteksi komponen rusak** bersifat heuristik: Tinkercad tidak punya API resmi, sehingga
  bridge memindai key model device, kelas/label DOM yang terlihat, dan baris Serial Monitor
  untuk kata `burn/damaged/overload/smoke/broken/short circuit`. Field `damage.checked`
  menyebut kanal yang benar-benar diperiksa supaya false negative terlihat.

## Arsitektur

```mermaid
flowchart LR
    A[Hermes Agent] -->|MCP stdio JSON-RPC| B[tk-mcp Rust Engine]
    B -->|Chrome DevTools Protocol| C[CDP WebSocket]
    C --> D[JS Bridge / window.__tkBridge]
    D --> E[Tinkercad Circuits Editor]
    B -. log ke stderr, stdout murni JSON-RPC .-> B
```

```text
src/
├── main.rs            # CLI args + tokio entry + rmcp stdio
├── lib.rs             # Expose modul untuk integration test
├── error.rs           # TkError (thiserror) + konversi ke ErrorData
├── job.rs             # Windows Job Object (KILL_ON_JOB_CLOSE) anti-orphan Chrome
├── browser.rs         # Deteksi Chrome + launch (profil terdedikasi)
├── devtools_http.rs   # HTTP /json/version & /json/list di port debug
├── cdp.rs             # WebSocket CDP: call/evaluate/screenshot + mouse_event_params
├── domain/            # Logika murni Rust, tanpa browser — semua unit-tested
│   ├── circuit.rs     # Skema netlist (serde)
│   ├── geom.rs        # Helper BoundingBox (inflate/intersect/union)
│   ├── router.rs      # A* ortogonal grid 8 px + soft cost
│   ├── breadboard.rs  # Topologi bus internal Breadboard Small/Large
│   ├── netgraph.rs    # Union-find node listrik (kabel + bus breadboard)
│   ├── wireplan.rs    # Perencana kabel: skip redundan, warna per peran
│   └── audit.rs       # Linter elektrik statis (short, Ohm, polaritas, floating)
└── mcp/
    ├── mod.rs
    ├── params.rs      # Parameter tool (schemars)
    ├── session.rs     # Siklus sesi + bridge_call + 7 operasi
    └── tools.rs       # ServerHandler: 7 tool

js/bridge.js           # Bridge halaman (include_str! ke binary, versi 15)
```

## Catatan operasional

- `tk_session_attach` menyalakan Chrome dengan `--user-data-dir` di D: — **tidak** memakai
  profil harian, dan port debug dipilih bebas lalu disimpan untuk pemanggilan berikutnya.
- Chrome diikat ke Windows Job Object → mati otomatis saat Hermes/mcp-server berhenti.
- Log ke **stderr** (stdout khusus JSON-RPC), tanpa cookie/token Autodesk.

## Ketahanan (failure modes)

| Kejadian | Perilaku |
|---|---|
| Tab Tinkercad di-refresh / ditutup | Aktor CDP mendeteksi socket putus, semua call yang menunggu langsung gagal `CdpClosed` (bukan menunggu timeout 30 s) dan client ditandai `closed` |
| Halaman tidak pernah menjawab | `CdpTimeout` — 30 s untuk call biasa, 90 s untuk screenshot; probe `Runtime.enable`/`Page.enable` saat attach dibatasi 5 s |
| Chrome belum siap | `devtools_http::wait_ready` (5 s untuk port yang sudah hidup, 30 s saat launch sendiri) |
| Browser/JS melempar error | `TkError::Bridge(msg)` — proses tetap hidup; tidak ada `.unwrap()`/`expect()` di jalur runtime (dijaga `clippy -D warnings` + audit manual) |
| Server MCP dibunuh | `KILL_ON_JOB_CLOSE` mematikan seluruh pohon Chrome (dibuktikan test `dropping_job_kills_assigned_child`) |
| Port debug tidak ada | `DevToolsUnreachable` dengan pesan cara menjalankan Chrome `--remote-debugging-port` |
