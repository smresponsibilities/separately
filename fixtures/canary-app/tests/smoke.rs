#[test]
fn canary_binary_is_built_for_workspace_tests() {
    assert!(std::path::Path::new(env!("CARGO_BIN_EXE_canary-app")).is_file());
}
