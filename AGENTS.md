# AGENTS.md — Kestrel Engineering, Security & Git Rules

All contributors and AI coding agents MUST follow these rules strictly across every phase.

---

## 1. Rust & Architecture Rules
- **Zero `unsafe` in Core:** `crates/kestrel-core/src/lib.rs` MUST declare `#![forbid(unsafe_code)]`. Use safe Rust concurrency (`Arc`, `AtomicU64`, `tokio::sync`, `CancellationToken`).
- **Non-blocking Async Runtime:** Never call synchronous disk I/O (`File::set_len`, `FileExt::write_all_at`, `rusqlite`) directly on Tokio worker threads. Dispatch via bounded `tokio::task::spawn_blocking`.
- **Error Handling Conventions:**
  - `kestrel-core` (library): Use `thiserror` (`CoreError`) with explicit, typed variants and `is_retryable()`.
  - `kestrel-cli` and `src-tauri` (binaries): Use `anyhow` for ergonomic context propagation.
- **No Mocks or Placeholders:** Never leave `todo!()`, `unimplemented!()`, or stubbed network/crypto logic in completed phases.

---

## 2. Security & Legal Guardrails
- **Local IPC Binding:** Bind the HTTP/WebSocket bridge strictly to `127.0.0.1`. Validate `Host`, `Origin`, and constant-time `Authorization: Bearer <token>` (`subtle::ConstantTimeEq`) on every protected route.
- **Path & Filename Sanitization:** Sanitize all filenames from `Content-Disposition`, URLs, or video titles. Strip `../`, null bytes, and OS-reserved names, and verify canonicalized destination paths remain inside the configured download directory.
- **SSRF Protection:** Reject loopback, RFC1918 private, and link-local IPs for requests originating from the Browser Extension unless explicitly approved by the user.
- **Legal & License Compliance:**
  - Dual-licensed `MIT OR Apache-2.0`. Never add GPL/AGPL crate dependencies (`cargo deny check` enforces this).
  - Never bundle `yt-dlp`, `ffmpeg`, or `clamav` binaries in the repository; invoke user-installed binaries via `PATH`.
  - **No DRM Circumvention:** Explicitly reject `SAMPLE-AES`, Widevine, FairPlay, or any DRM-encrypted stream with `CoreError::UnsupportedDrm`.

---

## 3. Automated Quality Gates (Required Before Any Merge)
Every phase branch MUST pass all of the following before merging to `main`:
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```
(In Phases 3–4, also pass `tsc --noEmit` and `npm run build`.)

---

## 4. International Open-Source Git Workflow
- **Protected `main`:** Never commit feature work directly to `main` after Phase 0 initialization.
- **Branch Naming:**
  - `feat/phase-<n>-<short-name>` (e.g., `feat/phase-1-core-engine`)
  - `fix/<scope>`, `docs/<scope>`, `chore/<scope>`
- **Conventional Commits:** Use `feat(scope): ...`, `fix(scope): ...`, `docs: ...`, `ci: ...`, `test(scope): ...`, `chore: ...`.
- **Merge Checkpoints:** Only merge a phase branch into `main` (`git merge --no-ff`) after all automated quality gates pass.
