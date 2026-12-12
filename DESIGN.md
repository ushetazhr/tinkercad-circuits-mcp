# DESIGN DOC — tk-mcp ("Lean Core, God-Tier Circuits")

> Server MCP native-Windows untuk merancang, mengaudit, dan men-debug rangkaian
> Tinkercad Circuits secara otonom. **Circuits saja** — 3D Design dan Codeblocks
> dihapus total dari scope.

---

## 1. Tujuan & non-tujuan

**Tujuan**
- Mengendalikan editor Tinkercad Circuits dari Hermes Agent: baca state, spawn
  komponen, wiring batch, audit elektrik, inject kode Arduino, jalankan simulasi,
  baca Serial Monitor.
- Deterministik: koordinat kanvas, nama pin, dan nilai komponen harus bisa
  diprediksi ulang antar pemanggilan.
- Ringan: satu `.exe` beberapa MB, RAM rendah, tanpa runtime tambahan.

**Non-tujuan**
- 3D Design, Codeblocks, import/export model 3D.
- Menggantikan simulator AVR Tinkercad (kita memakai simulator mereka, bukan
  menulis emulator sendiri).
- Otomasi login Autodesk (login manual sekali di profil terdedikasi).

---

## 2. Batasan keras (locked)

| Aspek | Keputusan |
|---|---|
| Target triple | `x86_64-pc-windows-gnu` |
| `RUSTUP_HOME` / `CARGO_HOME` | `D:\HERMES\_SYSTEM\rust\{rustup,cargo}` |
| Repo | `D:\HERMES\01_CODING\tools-utilitas\tinkercad-mcp` |
| `target-dir` | `D:\HERMES\_SYSTEM\cargo-target` (via `.cargo/config.toml`) |
| Profil Chrome | `D:\HERMES\_SYSTEM\tinkercad-chrome-profile` |
| Disk | semua artefak build di `D:` (C: hampir penuh) |
| Release profile | `opt-level="z"`, `lto=true`, `codegen-units=1`, `panic="abort"`, `strip=true` |

Dependency yang diizinkan: `rmcp` (stdio, macros, server, schemars), `tokio`
(fitur terbatas), `tokio-tungstenite` (CDP), `serde`/`serde_json`/`schemars`,
`windows-sys` (Job Object), `base64`, `futures-util` (sudah transitif lewat
tokio-tungstenite), `thiserror`, `tracing`.

Sengaja **tidak** dipakai: `clap` (parse manual ~40 baris), `reqwest`/`hyper`
(DevTools hanya HTTP/1.1 polos di localhost → parser TCP sendiri), TLS stack
(CDP `ws://` tanpa TLS), `anyhow` (error typed untuk pesan yang actionable).

---

## 3. Arsitektur

```
┌──────────────────────────── Hermes Agent ────────────────────────────┐
│  tool call (JSON)                                                    │
└──────────────────────────────┬───────────────────────────────────────┘
                               │ stdio (JSON-RPC)
┌──────────────────────────────▼───────────────────────────────────────┐
│ tk-mcp.exe                                                            │
│                                                                       │
│  mcp/tools.rs     7 tool + skema parameter (schemars)                 │
│  mcp/session.rs   kepemilikan sesi, merge CLI defaults, snapshot      │
│  cdp.rs           actor WebSocket: 1 socket, korelasi id, timeout      │
│  devtools_http.rs GET /json/version & /json/list (TCP polos)          │
│  browser.rs       deteksi Chrome, launch profil terdedikasi           │
│  job.rs           Windows Job Object KILL_ON_JOB_CLOSE               │
│  js/bridge.js     include_str! → dieksekusi di halaman                │
│  engine/*         (Fase 3) netlist model, router A*, linter elektrik  │
└──────────────────────────────┬───────────────────────────────────────┘
                               │ CDP WebSocket (127.0.0.1:<port>)
┌──────────────────────────────▼───────────────────────────────────────┐
│ Chrome 158 (profil terdedikasi, login Autodesk persisten)            │
│  Tinkercad Circuits — renderer kanvas + simulator AVR + editor kode   │
└──────────────────────────────────────────────────────────────────────┘
```

### Kenapa hybrid (Opsi C), bukan A atau B

- **A. Klik-koordinat murni** — rapuh terhadap perubahan UI, lambat (ratusan
  event), dan tidak menghasilkan netlist.
- **B. Reverse-engineer API privat Autodesk/ShareJS** — cepat, tetapi butuh
  OAuth/CSRF, mudah putus saat deploy, dan tidak memberi akses simulator lokal.
- **C. Hybrid (dipilih)** — CDP untuk kontrol browser + screenshot, `js/bridge.js`
  untuk membaca state runtime yang sebenarnya, dan logika berat (routing, linter,
  geometri) di Rust supaya bisa diuji offline tanpa Chrome.

Prinsip: **baca state lewat bridge, tulis aksi lewat CDP input events**. Jangan
pernah menebak state dari screenshot.

---

## 4. Model koordinat & determinisme

1. `tk_session_attach` mencatat *geometry baseline*: `surface.rect`
   (x, y, width, height), `devicePixelRatio`, `innerWidth/innerHeight`, `scroll`,
   dan flag `stable` (dua sampel 120 ms identik).
2. Semua koordinat tool dinyatakan dalam **CSS pixel relatif ke `surface.rect`**
   (origin kiri-atas kanvas), bukan koordinat layar.
3. `tk_inspect_canvas` memakai clip yang sama untuk screenshot, sehingga model
   bisa memetakan apa yang dilihatnya ke koordinat yang dipakai tool lain.
4. Kalau `stable=false` atau rect berubah antar panggilan, tool mengembalikan
   `viewport_changed: true` dan model wajib attach ulang sebelum menulis.

---

## 5. Kontrak tool

Semua tool mengembalikan **text (JSON)** dan, bila relevan, **ImageContent**.
Error memakai `McpError` dengan `data.kind` (lihat §8).

### 5.1 `tk_session_attach` — ✅ Fase 1
Input: `port?`, `chrome_path?`, `user_data_dir?`, `start_url?`, `headless?`, `reuse?`.
Perilaku:
- `reuse=true` (default) dan sesi hidup → kembalikan snapshot tanpa relaunch.
- `port`/`TK_CDP_PORT` diisi → mode **attach** (Chrome milik user, tanpa Job Object).
- selain itu → launch Chrome profil terdedikasi → tunggu `DevToolsActivePort` →
  pilih target (prioritas URL `/circuits/`) → connect CDP → probe mode.
Output: `status`, `port`, `target_id`, `url`, `title`, `mode`, `circuits_ready`,
`owns_browser`, `chrome_pid`, `user_data_dir`, `geometry`, `simulation_controls`,
`errors`, `next_step`.

### 5.2 `tk_inspect_canvas` — ✅ Fase 1
Input: `canvas_only?`, `include_state?`, `max_px?`.
Output: teks ringkasan + `ImageContent(image/png)`. `clip` menormalkan skala
supaya gambar tidak melebihi `max_px` pada sisi terpanjang.

### 5.3 `tk_circuit_read_netlist` — Fase 2
Output: `components[]` (`id`, `type`, `value`, `rotation`, `origin`, `pins[]`
dengan `name` + koordinat CSS), `wires[]` (`from`, `to`, `color`, `path`),
`breadboard` (`rails`, `strips` yang terisi), `power_domains[]`.

### 5.4 `tk_circuit_spawn_and_set` — Fase 2
Input: batch item `{type, x, y, rotation?, value?, color?, label?}`.
Perilaku: cari komponen di panel (fuzzy match nama), drag ke kanvas pada grid
bebas tabrakan (reservasi rect dari netlist), set properti lewat panel properti,
verifikasi hasil dengan membaca ulang netlist (bukan menganggap sukses).

### 5.5 `tk_circuit_auto_wire` — Fase 3A
Input: daftar koneksi `{from: "U1.13", to: "R1.a", color?}`, preferensi warna.
Pipeline: petakan pin → koordinat → **A\* ortogonal** pada grid 8/16 px dengan
obstacle = badan komponen + wire yang sudah ada (cost tambahan untuk
crossing) → emit path → klik-drag per segmen → verifikasi netlist.
Aturan warna: `VCC → red`, `GND → black`, sinyal → `blue`/`yellow`/`green`
round-robin; warna eksplisit selalu menang.

Status implementasi (`src/domain/wireplan.rs` + `router.rs`):
- Koneksi yang sudah satu bus breadboard atau satu node listrik **dilewati**
  (`skipped[].reason`), bukan digambar ulang.
- Badan dua komponen ujung tidak dijadikan obstacle (pad ada di dalam badan
  komponen itu sendiri); badan komponen lain tetap keras.
- Warna dihitung di rencana (`planned[].color`) tetapi **belum** mengubah warna
  kabel di UI Tinkercad — pemilihan warna visual butuh interaksi panel properti
  tambahan yang belum diuji.
- Eksekusi memakai `Input.dispatchMouseEvent` (move → press → interpolasi per
  segmen → release) lalu verifikasi ulang: kabel harus muncul di netlist **dan**
  kedua ujung harus satu node di graf. Belum diuji pada sesi Tinkercad hidup.

### 5.6 `tk_circuit_audit_electrical` — Fase 3
Linter statis murni Rust di atas netlist (tanpa Chrome → bisa unit test):
- LED tanpa resistor / arus > 25 mA (Ohm: `I = (Vs - Vf) / R`) — ambang default 25 mA
  di `tk_circuit_audit_electrical` dan bisa diturunkan lewat `max_current_ma`; Vf diambil
  dari warna LED (merah 2.0 V, hijau 3.0 V, biru 3.2 V)
- polaritas terbalik (LED, dioda, kapasitor elektrolit)
- `VCC`–`GND` short (union-find net yang sama)
- pin input mengambang (net dengan 1 node dan bukan output)
- mismatch level logika (5 V output → 3.3 V input)
- resistor 0 Ω / nilai tak valid, servo butuh arus > suplai

Output: `findings[]` dengan `severity` (`error`/`warning`/`info`), `rule`,
`component_ids`, `message`, `fix_hint`.

### 5.7 `tk_circuit_code_and_sim` — Fase 3
Input: `code?`, `action: start|stop|restart`, `serial_in?`, `wait_ms?`.
Output: `compile` (`ok`, `errors[]` baris AVR-GCC), `serial` (potongan output
baru), `indicators` (overload/komponen rusak), `sim_status`.

---

## 6. Anti-orphan (Windows)

`mcp_tool_lifecycle.py` di Hermes tidak punya `killpg` di Windows, jadi:

1. Setiap Chrome yang **kita** launch dimasukkan ke Job Object dengan
   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
2. Handle job dipegang `ChromeProcess`; `Drop` menutup handle → seluruh pohon
   proses Chrome (renderer, GPU, utility) mati.
3. Kalau `DevToolsActivePort` tidak muncul dalam 25 s, job langsung di-drop
   sebelum error dikembalikan (tidak ada browser zombie).
4. Mode attach **tidak** mengambil alih lifecycle browser user.
5. Diuji nyata: `job::tests::dropping_job_kills_assigned_child` spawn
   `cmd.exe` → assign → drop job → assert PID hilang dari `tasklist`.

---

## 7. Alur data CDP

`cdp.rs` memakai satu aktor yang memiliki `WebSocketStream` dan sebuah
`mpsc::Receiver<Command>`:

- `call()` mengalokasikan `id`, mendaftarkan `oneshot::Sender`, menaruh frame di
  outbox, lalu menunggu dengan timeout (30 s; screenshot 90 s).
- Frame masuk dipetakan `id → oneshot`; **event** (tanpa `id`) diabaikan.
- Socket error/close → semua pending di-flush sebagai `CdpClosed`, flag
  `closed` di-set supaya panggilan berikutnya gagal cepat (tidak menggantung).
- `evaluate()` mengembalikan `result.value`; `exceptionDetails` atau
  `subtype=error` dipetakan ke `Bridge`.
- `evaluate_json()` mem-parse string JSON dari bridge.

Bridge dipasang **idempoten** setiap panggilan (`if (window.__tkBridge.v === 1) return`),
jadi navigasi/reload tidak pernah mematikan tool.

---

## 8. Taksomi error

| `kind` | Arti | Aksi model |
|---|---|---|
| `chrome_not_found` | exe tidak ditemukan | isi `chrome_path` |
| `devtools_unreachable` | port tidak menjawab | launch Chrome / cek `--remote-debugging-port` |
| `cdp_connect` / `cdp_protocol` / `cdp_timeout` / `cdp_closed` | masalah transport | attach ulang |
| `no_page_target` | tidak ada tab page | buka tab Tinkercad |
| `not_tinkercad` | tab bukan tinkercad.com | navigasi |
| `not_circuits_editor` | mode bukan `circuits` | buka circuit, attach ulang |
| `bridge_failed` | exception JS | perbaiki selector/logika |
| `invalid_argument` | parameter salah (`INVALID_PARAMS`) | perbaiki input |
| `io_error` / `json_error` / `internal` | lokal | laporkan |

---

## 9. Strategi pengujian

| Lapis | Cara | Status |
|---|---|---|
| Unit Rust | `cargo test` — error mapping, arg builder, HTTP parser, frame dispatch | ✅ 23 lulus |
| Job Object nyata | spawn child Windows → drop job → PID mati | ✅ lulus |
| CDP end-to-end | mock WebSocket lokal: korelasi id, event diabaikan, base64, error | ✅ 8 lulus |
| HTTP keep-alive | server tidak menutup socket → body dibatasi `Content-Length` | ✅ lulus |
| Bridge JS | `node --check` + shim DOM: install idempoten, `probe()` shape | ✅ lulus |
| Live Chrome | `tk_session_attach` + `tk_inspect_canvas` pada Chrome 158 asli | ✅ terverifikasi (profil belum login) |
| Engine Fase 3 | unit test netlist + router + linter (tanpa browser) | ⏳ |

Aturan: klaim "selesai" hanya setelah perintah nyata dijalankan dan outputnya
dikutip (Iron Law `verification-before-completion`).

---

## 10. Fase & kriteria terima

**Fase 0 — fondasi** ✅ *selesai*: toolchain GNU 1.100.1 di `D:\HERMES\_SYSTEM\rust`,
`cargo build --release` menghasilkan `tk-mcp.exe` **1.6 MB**, 31 test hijau, Job Object
membunuh child (diverifikasi lewat `tasklist`).

**Fase 1 — session & visibility** ✅ *selesai*: `tk_session_attach` meluncurkan Chrome 158
dengan profil terdedikasi, menunggu DevTools HTTP, connect CDP, menyuntik bridge, dan
melaporkan `mode`/`circuits_ready`; `tk_inspect_canvas` mengembalikan PNG 37 KB sebagai
`ImageContent`. Verifikasi dilakukan pada Chrome asli (profil belum login → halaman
Autodesk, `circuits_ready:false` + `next_step`).

**Fase 2 — state & manipuasi** ⏳ `read_netlist` + `spawn_and_set` akurat pada
circuit uji (Arduino + breadboard + LED + resistor), diverifikasi dengan
membandingkan netlist sebelum/sesudah.

**Fase 3 — wiring, audit, simulasi** ⏳ `auto_wire` menghasilkan netlist yang
sama dengan target tanpa wire nyasar; `audit_electrical` menangkap 5 kasus uji;
`code_and_sim` menangkap error kompilasi dan output Serial.

---

## 11. Risiko & mitigasi

| Risiko | Mitigasi |
|---|---|
| Tinkercad ganti DOM/internal | bridge memakai heuristik + probe `candidateGlobals`; fallback klik koordinat |
| WebGL tidak jalan headless | default headed; `--headless` hanya untuk uji cepat |
| Login Autodesk kedaluwarsa | profil persisten + `next_step` yang jelas |
| Chrome orphan | Job Object + uji PID |
| Kanvas zoom berubah | baseline geometry + flag `stable`/`viewport_changed` |
| Binary membengkak | `opt-level="z"`, LTO, strip, tanpa TLS/HTTP stack |

---

## 12. Runtime contract discovery (Chrome/Tinkercad, 2026-12-09)

### 12.1 Kondisi dan batas pengamatan

Probe dieksekusi dengan CDP `Runtime.evaluate` terhadap tab Circuits aktual:
`https://www.tinkercad.com/things/iVXDJWRPcI4/editel?returnTo=%2Fdashboard`
(judul `Circuit design Epic Kasi - Tinkercad`). `document.readyState` adalah
`complete`, `circuit_editor.circuit_type` adalah `breadboard`, dan kanvas
ter-render sebagai SVG dengan viewport 1540×788 CSS px, DPR 1.25. Namun aplikasi
melaporkan `Connection failed to the tinkercad.com servers...`, `circuits_ready`
false, teks `No programmable components in this circuit`, dan koleksi model
semuanya kosong. Maka hasil ini membuktikan bentuk API/DOM yang ada, bukan data
contoh komponen terpasang, keberhasilan penyimpanan, atau semua perilaku saat
simulasi/koneksi sehat.

### 12.2 Objek state/model yang teramati

- Global runtime `window.circuit_editor` ditemukan (23 key): memuat `root`,
  `data`, `deviceLib`, `stateMachine`, `circuitEditor`, dan `designData`.
  `circuit_editor.root.circuit` adalah model circuit; model ini memiliki
  `circuit_type`, `devices`, `nets`, `wires`, `lib`, `module_terminals`.
- `circuit_editor.data.devices`, `.nets`, `.wires` adalah collection versi
  (bukan Array native). Probe membaca `size()` = 0 dan `getData()` dengan
  `content: {}`, `size: 0` pada ketiganya. Proto collection menyediakan
  `get`, `add`, `remove`, `swap`, `forEach`, `filter`, `values`, `keys`,
  `toJSON`, dan handler perubahan. Baca melalui metode collection/model;
  jangan bergantung pada `Object.keys(collection)` sebagai isi data.
- Proto `circuit_editor.root.circuit` mengungkap API model: `getData`,
  `setData`, `getJSON`, `getDeviceById`, `getAllTerminals`, `getAllNets`,
  `getAllSchematicElements`, `findNetForTerminal`, `findTerminalWithName`,
  `updateNetsFromWire`, `addDevice`, `removeDevice`, `addNet`, `removeNet`,
  `move`, `rotate`, `posableObjects`, `createDeviceInstance`.
  Ini adalah nama metode yang diamati; kontrak argumen / efek write belum diuji.
- Kelas runtime global `Circuits.DeviceData` menginisialisasi `name`, `did`,
  `terminals`, `subdevice`, `breadboard`, `properties` dan menyediakan
  `getDescription`, `getPropertyDescription`, `getPropertyValue`, `setProperty`,
  `setName`, `getTerminalName`, serta helper mapping ID deskripsi. Nama/tipe dan
  nilai komponen perlu dibaca dari objek data aktual; probe hanya mengidentifikasi
  API dan tidak memiliki instance untuk mengonfirmasi skema serialisasi.
- `Circuits.TerminalData` memiliki accessor breadboard/schematic
  `getBreadboardPos`, `getBreadboardX/Y`, `getBreadboardDir`, `getSchematicPos`,
  `getSchematicX/Y`, `getSchematicDir`, serta koneksi `getNet`, `getSegments`,
  `getTraceElementData`, `getType`. `Circuits.BreadboardTerminal` punya
  `getX`, `getY`, `getPos`, `getDir`, `getNet`; titik SVG tampak memakai
  translate/rotate dari deskripsi terminal. Belum dibuktikan apakah accessor
  mengembalikan world, board, atau screen coordinates dan belum ada pin instance
  untuk membandingkan koordinat. Normalisasi ke CSS pixel kanvas tetap perlu diuji.
- `Circuits.NetData` mempunyai `subnets`, `segments`, `vias`, `pins` serta
  `getTerminals`, `getAllSegments`; `Circuits.WireData` mempunyai `begin`,
  `end`, `color`, `getNet`, `getOther`, `getPos`, `setBegin/End`;
  `BendableWireData` menambah `offset`, `addPoint`, tipe konektor. Model yang
  teramati juga expose `updateNetsFromWire`/`findNetForTerminal`. `nets` dan
  `wires` adalah dua struktur terpisah; jangan menganggap keduanya setara
  sebelum memetakan wire endpoint ke terminal/net.
- Posisi/rotasi device tampaknya ditangani oleh model circuit (`move`, `rotate`)
  dan data/view. Property rotasi, nama pin, unit/nilai resistor atau kapasitor
  belum diamati pada instance nyata. `BreadboardElement` menyediakan view
  `showInspector`, `setComponentInspector`; view `BreadboardTerminal` menyediakan
  koordinat display. Hal tersebut bukan bukti nilai tertentu atau selector inspector.

### 12.3 DOM aktual dan locator yang diprobe

Selector di bawah dicatat dari DOM aktual halaman ini, termasuk beberapa elemen
panel tersembunyi. Gunakan sebagai locator awal dengan pemeriksaan keberadaan,
visibilitas dan keadaan sebelum aksi; kelas privat dapat berubah pada deploy.

| Area | Locator / runtime yang terlihat | Batas verifikasi |
|---|---|---|
| Katalog | `.editor__component_picker`, `.editor__component_picker__groups__items`; item `.editor__component_picker__groups__item[data-did="…"]`; item menyediakan `data-did` dan `data-type` | Contoh `Resistor` ID `53184`, `LED` `58422`, `Capacitor` `57752`, `Arduino Uno R3` `132521`; klik/drag belum dilakukan |
| Pencarian katalog | `input#q[placeholder="Search"]`, `button.js-search-btn`; runtime `circuit_editor.circuitEditor.componentPicker.search`, metode picker `initializeSearch`, `doSearch`, `loadGroup`, `addItem`, `onInsertStart` | Nilai input/hasil pencarian dan semantik drag/spawn belum diuji |
| Kategori/view katalog | `#COMPONENT_CATEGORY_SELECT`, `.js-component-list` | DOM menampilkan `Components`, `Basic` dan item; selector hanya observed |
| Kanvas | `svg` aktual; `circuit_editor.circuitEditor.breadboardGui` / editor view | Kanvas berukuran 1540×788 CSS px dalam probe. Tidak ada atribut id/class stabil pada SVG teramati |
| Inspector | `.inspector.inspector--breadboard.breadboard`; `Circuits.Inspector` proto `buildAndShow`, `show`, `hide`, `build`, `enable`, `disable` | Elemen ada tetapi opacity 0/kosong karena tidak ada device terpilih. Field nilai dan selector input tidak dapat diverifikasi |
| Tombol Code | `#CODE_EDITOR_ID.js-toggle_code_panel` (anchor berlabel `Code`) | Locator/text terlihat; aksi toggle tidak dilakukan |
| Panel / editor kode | `.code_panel.js-editor__sidebar`, `.js-code_panel__texteditor`, `textarea.js-code_editor__textarea`; runtime `circuit_editor.circuitEditor.codePanel`, `.code_editor` | Textarea ada di DOM tetapi editor/panel no-device tidak aktif; member `code_textarea` pada instance editor bukan DOM handle (runtime melaporkannya sebagai string). API editor memuat `setCode`, `showCodeEditor`, `hideCodeEditor`, `toggleEditorMode` |
| Start/Stop Simulation | `#SIMULATION_ID.js-toggleSimulation`; teks aktual `Start Simulation`; descendant `.js-simulation-play`, `.js-simulation-stop`, `.js-simulation-text` | DOM menunjukkan kontrol stop berkelas `hide`; state machine punya `simulatorRunning`, `simulatorStopped`, `simulatorCompiling`. Start/stop tidak diklik |
| Serial Monitor | `#SERIAL_MONITOR_ID.js-toggle_serial_monitor`; panel `.js-code_panel__serial`, konten `.js-code_panel__serial__text`, input `.js-code_panel__serial__input`, tombol `.js-code_panel__serial__send` / `.js-code_panel__serial__clear` | Markup ditemukan, panel tersembunyi (`hidden`, height 0) dan Serial Monitor tidak aktif; belum menguji input/output runtime |

### 12.4 Kontrak fase berikutnya dan batas aman

1. Gunakan `root.circuit` sebagai sumber canonical untuk membaca device/net/wire;
   unwrap collection dengan API data model teramati, lalu serialisasi ke skema MCP
   netlist sendiri. Jangan menulis langsung ke collection sebelum uji round-trip.
2. Untuk instance device uji, validasi `name`, `did`, `getDescription()`,
   `properties`/`getPropertyValue`, `terminals`, posisi device dan rotasi;
   untuk setiap terminal validasi nama, ID, net, posisi breadboard, posisi layar
   hasil transformasi view, dan hasil setelah rotate/move.
3. Buat rangkaian uji Resistor + Capacitor + LED + Arduino dengan beberapa wire
   saat koneksi sehat; bandingkan runtime dengan screenshot dan operasi UI manual.
   Uji nilai/unit dan orientasi, endpoint `begin/end`, warna serta pemetaan
   net/subnet sebelum menyelesaikan `read_netlist` / `spawn_and_set`.
4. Locator DOM adalah bukti snapshot dan dapat berubah; periksa keberadaan dan
   visibilitas elemen saat runtime. Prioritaskan bridge untuk pembacaan; aksi
   tulis melalui UI harus diikuti pemeriksaan keadaan.
5. Selector/API untuk output Serial Monitor ketika simulasi berjalan dan untuk
   spawn via drag-drop belum terverifikasi. Kontrol `Start/Stop` dan panel Code
   baru dibuktikan dari DOM. Error koneksi Tinkercad menghalangi validasi online,
   persistence, kompilasi, dan output serial.

> Catatan: Semua class/method/selector di atas adalah hasil inspeksi bundle/UI
> privat Tinkercad pada sesi ini, bukan API publik yang dijamin kompatibel.
> Probe yang dijalankan bersifat read-only; jangan jalankan method bernama
> `add*`, `set*`, `move`, `rotate`, `show` atau klik tombol pada rangkaian user
> tanpa skenario test yang disetujui dan verifikasi dampak.

