# AGENTS.md — Nhịp

Rust workspace: `crates/nhip-core/` (pure backend) and `src/` (`egui`/`eframe` UI).

- Verify changes with `RUSTFLAGS="-D warnings" cargo test --workspace --locked` (includes `tests/repo_invariants.rs` for dependency, audio-test, popup, headless-egui, and shader rules).
- Mirror local (`src/ui/pages.rs`) and online (`src/ui/ytm.rs`) UI edits; capture screenshots via `cargo run --locked -- --size 1304x724 --page <p> --screenshot out.png`.
- Turn recurring mistakes into tests or checks in `tests/repo_invariants.rs`, not prose.
