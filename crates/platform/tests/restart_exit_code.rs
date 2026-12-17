use std::path::Path;

#[test]
fn the_launch_scripts_restart_on_the_same_exit_code() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/worker-update.mjs");
    let text = std::fs::read_to_string(&script).expect("the worker update script exists");
    let declared = format!("export const RESTART_EXIT_CODE = {};", autopilot_platform::RESTART_EXIT_CODE);
    assert!(text.contains(&declared), "{} must declare `{declared}`", script.display());
}
