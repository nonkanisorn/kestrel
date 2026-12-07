# Kestrel — System Architecture & Blueprint

> **Status:** Phase 0 Blueprint
> **Targets:** Linux & macOS (`x86_64` / `aarch64`)
> **License:** Dual-licensed `MIT OR Apache-2.0`

---

## 1. Monorepo & Cargo Workspace Structure

```text
kestrel/
├── Cargo.toml                  # Cargo workspace root (resolver = "2")
├── deny.toml                   # cargo-deny license & RUSTSEC advisory policy
├── ARCHITECTURE.md             # System design, schemas, and data flows
├── AGENTS.md                   # Engineering, security, and Git workflow rules
├── crates/
│   ├── kestrel-core/           # #![forbid(unsafe_code)] core download & media engine
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── error.rs        # CoreError (thiserror) + retryability
│   │       ├── engine.rs       # KestrelEngine facade & mpsc command loop
│   │       ├── scheduler/
│   │       │   ├── coordinator.rs  # Queue, concurrency semaphore, CancellationToken
│   │       │   └── rate_limiter.rs # Token-bucket global & per-task limiter
│   │       ├── http/
│   │       │   ├── preflight.rs    # HEAD / GET 0-0 probe, Content-Disposition
│   │       │   ├── range_worker.rs # Async worker + exponential backoff
│   │       │   └── work_stealer.rs # Mutex<Vec<ChunkSlot>> atomic [start, end) split
│   │       ├── media/
│   │       │   ├── hls.rs          # m3u8-rs Master/Media + safe-Rust AES-128
│   │       │   ├── ytdlp.rs        # yt-dlp --dump-single-json extractor (via PATH)
│   │       │   └── muxer.rs        # ffmpeg -c copy staging mux + atomic rename
│   │       ├── storage/
│   │       │   ├── disk.rs         # Bounded spawn_blocking pool + write_all_at (pwrite)
│   │       │   └── db.rs           # rusqlite (bundled, WAL mode) via spawn_blocking
│   │       ├── security/
│   │       │   ├── sanitizer.rs    # Filename sanitization + canonical path check
│   │       │   ├── ssrf.rs         # Scheme & CIDR IP validation
│   │       │   ├── checksum.rs     # Streaming SHA-256 / MD5 verification
│   │       │   └── av.rs           # Magic-byte check, ClamAV (PATH), macOS quarantine, opt-in SHA-256 lookup
│   │       └── ipc/
│   │           ├── server.rs       # axum bound strictly to 127.0.0.1:<port>
│   │           ├── middleware.rs   # Host, Origin, constant-time Bearer Token
│   │           └── routes.rs       # REST + WebSocket handlers
│   └── kestrel-cli/            # Headless CLI binary (anyhow + clap)
│       ├── Cargo.toml
│       └── src/main.rs
├── src-tauri/                  # Tauri v2 desktop backend + React/Tailwind frontend
├── browser-extension/          # Manifest V3 extension (Chrome / Brave / Firefox)
└── .github/
    ├── workflows/ci.yml
    ├── ISSUE_TEMPLATE/
    └── PULL_REQUEST_TEMPLATE.md
```

---

## 2. Verified Crate Dependencies (`crates.io`)

| Crate | Version | Purpose |
| :--- | :--- | :--- |
| `tokio` | `1.54.1` | Async runtime (`rt-multi-thread`, `macros`, `process`, `sync`, `time`) |
| `tokio-util` | `0.7.20` | `CancellationToken` for clean pause/cancel propagation |
| `reqwest` | `0.13.5` | HTTP/1.1 & HTTP/2 (`rustls-tls`, `stream`; optional `http3` feature) |
| `axum` | `0.8.9` | Local authenticated HTTP & WebSocket IPC server (`127.0.0.1`) |
| `rusqlite` | `0.43.0` | SQLite persistence (`bundled` feature, WAL mode via `spawn_blocking`) |
| `thiserror` | `2.0.21` | Structured library error types in `kestrel-core` |
| `anyhow` | `1.0.105` | Application error context in `kestrel-cli` and `src-tauri` |
| `serde` / `serde_json` | `1.0.229` / `1.0.157` | Serialization for IPC, settings, and `yt-dlp` JSON |
| `sha2` / `md-5` | `0.11.3` / `0.11.0` | Streaming SHA-256 and MD5 integrity verification |
| `m3u8-rs` | `6.0.1` | Native Rust `.m3u8` Master & Media playlist parser |
| `aes` / `cbc` | `0.9.4` / `0.2.1` | Safe-Rust `#EXT-X-KEY` `AES-128` HLS segment decryption |
| `subtle` | `2.6.1` | Constant-time Bearer Token comparison |
| `rand` | `0.10.4` | CSPRNG for 256-bit Bearer Token generation & retry jitter |
| `xattr` | `1.7.0` | macOS `com.apple.quarantine` extended attribute tagging |
| `url` / `uuid` | `2.5.9` / `1.29.3` | Strict URL parsing and task IDs (`v4`) |
| `tracing` / `tracing-subscriber` | `0.1.44` / `0.3.23` | Structured async diagnostics |
| `clap` | `4.6.10` | CLI argument parsing in `kestrel-cli` |

---

## 3. Data Flow Diagrams

### (a) Multi-Chunk HTTP Download with Dynamic Work Stealing

```mermaid
sequenceDiagram
    participant C as DownloadCoordinator
    participant W1 as Worker 1 (Slow)
    participant W2 as Worker 2 (Idle)
    participant D as DiskWriterPool (spawn_blocking)

    C->>C: Preflight HEAD (or GET 0-0)\nCheck Accept-Ranges, Content-Length, ETag
    C->>D: File::set_len(total_bytes)
    C->>W1: Assign [0, 50MB)
    C->>W2: Assign [50MB, 100MB)
    loop Every 64KB buffer
        W1->>D: write_all_at(buf, W1.cursor)
        W2->>D: write_all_at(buf, W2.cursor)
    end
    Note over W2: W2 finishes [50MB, 100MB)
    W2->>C: RequestWork()
    C->>C: Lock chunk table\nFind max remaining >= 1 MiB (W1: 30MB left)
    C->>C: Split atomically: W1.end = 35MB, W2 = [35MB, 50MB)
    C-->>W2: Assign [35MB, 50MB)
    W1->>W1: Stops cleanly at cursor == 35MB
```

**Design Invariants:**
- `FileExt::write_all_at` (`pwrite`) is synchronous; all writes run in a bounded `spawn_blocking` pool sharing `Arc<std::fs::File>` so Tokio workers never stall.
- Servers returning `200 OK` (no `Range`) or omitting `Content-Length` fall back to single-stream mode.
- On resume, `ETag` and `Last-Modified` are re-validated; expired URLs (`403`/`410`) transition to `NeedsUrlRefresh`.

### (b) Parallel HLS (`.m3u8`) & `yt-dlp` Media Pipeline

```mermaid
flowchart TD
    In["Media URL"] --> Detect{"YouTube/Social\nor Direct .m3u8?"}
    Detect -->|Social/YouTube| YTDLP["yt-dlp --dump-single-json\n(system PATH)"]
    YTDLP --> Select["Select Format / Resolution (up to 4K)"]
    Select --> Streams["Download Video + Audio Streams\nvia HttpRangeEngine"]
    Streams --> Mux["ffmpeg -c copy -> staging file\n-> atomic rename"]

    Detect -->|.m3u8| Parse["m3u8-rs Parser"]
    Parse -->|Master Playlist| Var["Select Variant + Audio Track"] --> MediaPL["Fetch Media Playlist"]
    Parse -->|Media Playlist| MediaPL
    MediaPL --> Key{"#EXT-X-KEY?"}
    Key -->|SAMPLE-AES / DRM| Reject["Fail Fast: UnsupportedDrmError"]
    Key -->|AES-128| Decrypt["Fetch Key + Safe-Rust AES-128 Decrypt"]
    Key -->|NONE| Segs["Concurrent Segment Pool (8-16 workers)\nForward Referer / User-Agent / Cookie"]
    Decrypt --> Segs
    Segs --> Mux
```

### (c) Authenticated Browser Extension IPC

```mermaid
sequenceDiagram
    participant Page as Untrusted Web Page
    participant Ext as Browser Extension (MV3)
    participant IPC as Local Bridge (127.0.0.1:17890)
    participant Core as kestrel-core

    Page->>IPC: POST /v1/downloads (CSRF attempt)
    IPC-->>Page: 403 Forbidden (Invalid Origin / Missing Bearer)

    Ext->>IPC: POST /v1/downloads\nHost: 127.0.0.1:17890\nOrigin: chrome-extension://...\nAuthorization: Bearer <token>
    IPC->>IPC: 1. Host check (127.0.0.1 / localhost)\n2. Origin check (extension / empty)\n3. Constant-time Bearer check\n4. SSRF check (block RFC1918 / loopback / link-local)
    IPC->>Core: Sanitize filename & enqueue download
    Core-->>Ext: 202 Accepted { task_id }
```

---

## 4. SQLite Persistence Schema (WAL Mode)

```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE downloads (
    id                TEXT PRIMARY KEY,
    url               TEXT NOT NULL,
    final_path        TEXT NOT NULL,
    filename          TEXT NOT NULL,
    category          TEXT NOT NULL, -- Video, Audio, Compressed, Programs, Documents, Other
    total_bytes       INTEGER,
    downloaded_bytes  INTEGER NOT NULL DEFAULT 0,
    etag              TEXT,
    last_modified     TEXT,
    expected_checksum TEXT,
    scan_status       TEXT NOT NULL DEFAULT 'NotScanned', -- NotScanned, Clean, Quarantined, Skipped
    status            TEXT NOT NULL, -- Queued, Downloading, Paused, NeedsUrlRefresh, Muxing, Verifying, Scanning, Quarantined, Completed, Failed
    error_message     TEXT,
    headers_json      TEXT NOT NULL DEFAULT '{}',
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
);

CREATE TABLE chunks (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    download_id   TEXT NOT NULL REFERENCES downloads(id) ON DELETE CASCADE,
    chunk_index   INTEGER NOT NULL,
    start_offset  INTEGER NOT NULL,
    end_offset    INTEGER NOT NULL,
    cursor_offset INTEGER NOT NULL,
    status        TEXT NOT NULL      -- Pending, Active, Completed
);

CREATE TABLE settings (
    key        TEXT PRIMARY KEY,
    value_json TEXT NOT NULL
);
```

---

## 5. 4-Phase Implementation Plan

1. **Phase 1 (`feat/phase-1-core-engine`):** Core Rust Engine (`kestrel-core` + `kestrel-cli`), multi-chunk HTTP Range + Work Stealing, `spawn_blocking` `pwrite` pool, SQLite WAL persistence, exponential backoff, streaming SHA-256/MD5, path sanitization, `security/av.rs` (magic-byte check, ClamAV via `PATH`, macOS `com.apple.quarantine`, quarantine isolation), and local mock Range server integration tests.
2. **Phase 2 (`feat/phase-2-hls-ytdlp`):** `yt-dlp` format extraction (via `PATH`), native `.m3u8` Master/Media parser, concurrent segment downloader with custom header forwarding, safe-Rust `AES-128` decryption, DRM rejection, and `ffmpeg -c copy` staging muxer.
3. **Phase 3 (`feat/phase-3-tauri-ui`):** Tauri v2 + React (TS) + Tailwind CSS desktop GUI, 150ms throttled speed sparkline & Chunk Heatmap, token-bucket speed limiter, auto-categorization, drag-and-drop URLs, dark/light themes, Quarantine Manager, opt-in SHA-256 hash lookup settings, and 256-bit Bearer Token pairing UI.
4. **Phase 4 (`feat/phase-4-browser-ext`):** Manifest V3 Browser Extension (Chrome/Brave/Firefox) intercepting large files and `.m3u8` streams with `Referer`/`User-Agent`/opt-in `Cookie` forwarding, paired with the hardened `127.0.0.1` Local IPC bridge and full security test suite.
