## Summary

Describe the change, why it is needed, and link any related issue.

## Checklist

- [ ] `cargo fmt --check` passes cleanly
- [ ] `cargo clippy --all-targets --locked -- -D warnings` passes
- [ ] `cargo clippy --no-default-features --all-targets --locked -- -D warnings` passes
- [ ] `cargo test --locked` and `cargo test --no-default-features --locked` pass
- [ ] Zero `unsafe` blocks introduced in `src/` or `tests/`
- [ ] New tests are hermetic (`cfg!(test)`, temp dirs, `FREEMUX_NO_QUOTA=1`, mock CLIs) and do not touch user credentials or network
- [ ] Docs / `README.md` / `docs/reference.md` / `BackendCapabilities` updated if backend behavior or config changed
