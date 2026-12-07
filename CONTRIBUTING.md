# Contributing to Kestrel

Thank you for your interest in contributing to Kestrel!

## Development Workflow

1. Fork the repository and create a branch from `main`:
   - `feat/<short-name>` for new features
   - `fix/<short-name>` for bug fixes
   - `docs/<short-name>` for documentation updates
2. Follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat(core): ...`, `fix(hls): ...`, `docs: ...`).
3. Ensure all rules in [AGENTS.md](AGENTS.md) are respected:
   - Zero `unsafe` code in `kestrel-core` (`#![forbid(unsafe_code)]`)
   - No `todo!()` or `unimplemented!()` in PRs
   - Compatible licenses only (`MIT OR Apache-2.0` policy via `cargo deny check`)

## Local Quality Gates

Before opening a Pull Request, run:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```
