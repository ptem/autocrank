#![allow(
    clippy::allow_attributes,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "integration test helpers and end-to-end scenarios"
)]

mod e2e {
    mod cards;
    mod common;
    mod cook;
    mod library;
    mod manuscript;
    mod serve_sync;
    mod spools;
}
