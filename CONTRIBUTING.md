# Contributing to lifesql

`lifesql` is a zero-dependency Rust CLI and MCP server (`Cargo.toml` must remain at `0` crates).

## Local Checks

```bash
cargo clippy --all-targets -- -D warnings
cargo test
cargo run --release -- selftest
```

New importers or SQLite3 encoding features should include deterministic fixtures in `src/selftest.rs`.
