use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const SCRIPT: &str = r#"#!/bin/sh
cd "$(dirname "$0")/containers" || exit 1
[ -f ../down ] && { echo "Cannot connect to the Docker daemon" >&2; exit 1; }
state() { [ -f "$1" ] || { echo "No such container: $1" >&2; exit 1; }; echo "$2" > "$1"; }
verb="$1"
for last; do :; done
case "$verb" in
  run)
    while [ $# -gt 0 ]; do
      case "$1" in
        --name) name="$2"; shift ;;
        --label) labels="$labels$2
"; shift ;;
      esac
      shift
    done
    echo running > "$name"
    printf '%s' "$labels" > "../labels/$name" ;;
  ps)
    for arg; do
      case "$arg" in
        --all) all=1 ;;
        label=*) wanted="${arg#label=}" ;;
        *.Label*) shown="$(echo "$arg" | sed 's/.*Label "\([^"]*\)".*/\1/')" ;;
      esac
    done
    for name in *; do
      [ -f "$name" ] || continue
      [ -n "$all" ] || [ "$(cat "$name")" = running ] || continue
      grep -q "^$wanted\(=\|\$\)" "../labels/$name" || continue
      printf '%s' "$name"
      [ -z "$shown" ] || printf '\t%s' "$(sed -n "s/^$shown=//p" "../labels/$name")"
      echo
    done ;;
  list) ls ;;
  pause) state "$last" paused ;;
  stop) state "$last" exited ;;
  inspect)
    case "$(cat "$last" 2>/dev/null)" in
      paused) echo '[{"State":{"Running":true,"Paused":true}}]' ;;
      running) echo '[{"State":{"Running":true,"Paused":false}}]' ;;
      *) exit 1 ;;
    esac ;;
  rm) rm -f "$last" "../labels/$last" ;;
esac
"#;

pub struct FakeEngine {
    dir: tempfile::TempDir,
}

impl FakeEngine {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for part in ["containers", "labels"] {
            std::fs::create_dir(dir.path().join(part)).unwrap();
        }
        let engine = FakeEngine { dir };
        std::fs::write(engine.bin(), SCRIPT).unwrap();
        std::fs::set_permissions(engine.bin(), std::fs::Permissions::from_mode(0o755)).unwrap();
        // macOS checks a new executable the first time it runs, which can outlast a command's time limit.
        assert!(std::process::Command::new(engine.bin()).arg("list").status().unwrap().success());
        engine
    }

    pub fn bin(&self) -> PathBuf {
        self.dir.path().join("engine")
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    pub fn put(&self, name: &str, state: &str, labels: &str) {
        std::fs::write(self.dir().join("labels").join(name), labels).unwrap();
        self.set(name, state);
    }

    pub fn set(&self, name: &str, state: &str) {
        std::fs::write(self.dir().join("containers").join(name), format!("{state}\n")).unwrap();
    }

    pub fn state(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir().join("containers").join(name)).ok().map(|state| state.trim().to_owned())
    }
}
