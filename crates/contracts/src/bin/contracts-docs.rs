//! Writes `tools/dev-portal/contracts.json`, or with `--check` fails when it is out of date.

use std::path::PathBuf;

fn main() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/dev-portal/contracts.json");
    let text = serde_json::to_string_pretty(&autopilot_contracts::docs::export()).expect("the export serialises") + "\n";
    if std::env::args().any(|arg| arg == "--check") {
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            eprintln!("{} is out of date: run `pnpm contracts:docs`", path.display());
            std::process::exit(1);
        }
        return;
    }
    std::fs::write(&path, text).expect("write contracts.json");
}
