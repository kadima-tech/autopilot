# Maintenance

## Maintenance Log

- **2026-11-11**: Added the `apps/native` Cargo workspace (GPUI engineering
  view). Pinned `gpui = "=0.2.2"` from crates.io, with the `runtime_shaders`
  feature so builds do not need Xcode's separately-downloaded Metal toolchain.
  The macOS helper crates (`objc 0.2`, `core-graphics 0.24`, `image 0.25`,
  `raw-window-handle 0.6`) are chosen to match what gpui already links.
  `ureq` in `autopilot-shared` builds without TLS (it only talks to
  localhost).

## Recurring Patterns

None recorded yet. Likely candidate: bumping `gpui` means re-checking the
pinned helper crates and the coexistence notes in
`docs/architecture/03-native-surfaces.md`.
