// Copyright 2026 Mounir R'Quiba
// SPDX-License-Identifier: Apache-2.0

//! The committed fixtures are exactly what the builder produces: anyone can regenerate
//! and check them.

#![allow(
    clippy::unwrap_used,
    reason = "test helpers: a failing unwrap is the test failure, with its location"
)]

mod common;

use std::fs;

use common::{all_fixtures, data_path, read_fixture};

#[test]
fn derived_committed_fixtures_match_the_builder() {
    for (relative_path, expected_bytes) in all_fixtures() {
        assert_eq!(
            read_fixture(relative_path),
            expected_bytes,
            "{relative_path} differs from the builder: run the ignored test \
             `derived_regenerate_fixtures` and commit the result"
        );
    }
}

#[test]
fn derived_builder_is_deterministic() {
    assert_eq!(all_fixtures(), all_fixtures());
}

/// Writes the fixtures; run on purpose with `cargo test --test fixtures --
/// --ignored`.
#[test]
#[ignore = "rewrites tests/data; run on purpose after changing the builder"]
fn derived_regenerate_fixtures() {
    for (relative_path, bytes) in all_fixtures() {
        let path = data_path(relative_path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}
