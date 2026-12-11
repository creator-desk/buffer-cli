# Contributing

- `make verify` before every push: fmt, clippy with warnings denied, the
  offline tests, and the smoke run. CI runs the same.
- Tests never reach Buffer or the keychain (AGENTS.md, "Tests are
  offline"). A new operation gets an invented fixture in
  `tests/fixtures/buffer` and a route in the stub (`tests/support/mod.rs`).
- A change to a request updates `docs/api.md` in the same commit.
- Pull requests are squash-merged after review and green checks.
