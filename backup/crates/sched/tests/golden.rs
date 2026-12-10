//! Native check of the golden values (tests/common/golden.rs). The same
//! check runs on wasm32 in tests/wasm.rs.

mod common;

#[test]
fn native_results_match_golden_values() {
    common::golden::check();
}
