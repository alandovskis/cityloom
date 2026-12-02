# Treadle

Treadle is the software factory's coordinator, written in Rust. It is a Cargo workspace of its own, outside CityLoom's
product workspace and version; CI checks it in the `Treadle` job when a path under this folder changes.

- `treadle-core`: the library.
- `treadle`: the command, `treadle`.

Run `cargo fmt --check`, `cargo clippy -- -D warnings` and `cargo test` here.
