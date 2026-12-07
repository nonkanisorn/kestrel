# Kestrel

**A fast, memory-safe, open-source download manager for Linux and macOS — built in Rust + Tauri v2.**

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Rust: #![forbid(unsafe_code)]](https://img.shields.io/badge/rust-forbid(unsafe__code)-orange.svg)](ARCHITECTURE.md)
[![Platform: Linux & macOS](https://img.shields.io/badge/platform-Linux%20%7C%20macOS-lightgrey.svg)](ARCHITECTURE.md)

> **Project Status:** Phase 0 (Architecture & Blueprint complete). See [ARCHITECTURE.md](ARCHITECTURE.md) for the full system design and 4-phase roadmap.

---

## Features

- **Multi-Connection Engine & Dynamic Work Stealing:** 8–32 adaptive HTTP/1.1 & HTTP/2 connections with lock-free offset writes (`pwrite` via bounded `spawn_blocking` pool) and sparse pre-allocation (`File::set_len`) — no slow end-of-file merging.
- **Crash-Safe Pause & Resume:** SQLite WAL state persistence with `ETag` / `Last-Modified` validation, exponential backoff retries, and expired URL refresh (`NeedsUrlRefresh`).
- **Parallel HLS (`.m3u8`) & `yt-dlp` Integration:** Native Rust `.m3u8` Master/Media parser, concurrent segment downloading, safe-Rust `AES-128` decryption, and clean `ffmpeg -c copy` muxing via user-installed binaries (`PATH`).
- **Built-in Malware & Integrity Checks:** Streaming SHA-256/MD5 verification, magic-byte vs. extension mismatch detection, optional local ClamAV scanning, macOS `com.apple.quarantine` tagging, and isolated quarantine management.
- **Tauri v2 Desktop GUI & MV3 Browser Extension:** Real-time 150ms throttled speed graphs, Chunk Heatmap, token-bucket speed limiter, and authenticated `127.0.0.1` local bridge (256-bit Bearer Token + Origin/Host + SSRF guards).

---

## Architecture & Roadmap

See [ARCHITECTURE.md](ARCHITECTURE.md) for component diagrams, SQLite schema, and crate versions, and [AGENTS.md](AGENTS.md) for contributor & security rules.

1. **Phase 1:** Core Rust Engine (`kestrel-core` + `kestrel-cli`) + Mock Range Server tests
2. **Phase 2:** YouTube (`yt-dlp`) & Parallel HLS (`.m3u8`) Engine
3. **Phase 3:** Tauri v2 + React + Tailwind Desktop GUI
4. **Phase 4:** Manifest V3 Browser Extension & Authenticated Local IPC

---

## Legal & Acceptable Use Disclaimer

Kestrel is a general-purpose download accelerator and media archiver intended solely for content that you own or have explicit legal permission to download. Kestrel **does not** circumvent DRM (such as Widevine, FairPlay, or `SAMPLE-AES`), CAPTCHAs, or paywalls, and does not bundle third-party GPL binaries (`ffmpeg`, `yt-dlp`, `clamav`). Users are responsible for complying with applicable laws and website terms of service.

---

## License

Dual-licensed under either of:

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.
