## Summary
<!-- Briefly describe what this PR changes and why -->

## Checklist
- [ ] Follows Conventional Commits (`feat(...)`, `fix(...)`, `docs(...)`)
- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --workspace` passes
- [ ] `cargo deny check` passes (no incompatible licenses or advisories)
- [ ] Zero `unsafe` code added to `kestrel-core`
