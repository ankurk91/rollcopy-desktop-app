# AGENTS.md

Notes for AI coding agents working on Rollcopy. Humans: see [README.md](README.md).

## Project

Desktop app for Linux and Windows (Rust, [gpui](https://github.com/zed-industries/zed) via `gpui-kit`) that
copies photos and videos from an iPhone over USB. Both platforms are supported. Code for one platform
sits behind `cfg` and must not change the other's behaviour without saying so (Windows notes:
docs/NOTES.md). The plan and decisions are in [docs/PLAN.md](docs/PLAN.md); findings, gotchas and quirks
in [docs/NOTES.md](docs/NOTES.md). Read both first.

```
crates/rollcopy-device   usbmuxd (Linux) or Apple Mobile Device Service (Windows), lockdown, AFC:
                         listing, pairing, device info, read-only file access
crates/rollcopy-library  Photos.sqlite reader, DCIM fallback, item model, filters, search, sort
crates/rollcopy-convert  HEIC→JPG (libheif on Linux, heifer on Windows), MOV→MP4 (ffmpeg), checks
crates/rollcopy-queue    copy jobs, conflicts, retry, failure history
crates/rollcopy-app      gpui UI, tray, preferences (binary: rollcopy)
crates/rollcopy-cli      headless CLI for testing the crates above
packaging/icons          app and tray icons (SVG; rollcopy.ico for Windows)
packaging/linux          .desktop, metainfo, install script, AppImage/portable/CI helpers
packaging/windows        Inno Setup installer script
.github/workflows        ci-linux, ci-windows (pushes to main, PRs); release (vX.Y.Z tags); flatpark
```

## Commands

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings   # lint policy: [workspace.lints]
cargo test --workspace --locked
cargo run -p rollcopy-app                 # the app
cargo run -p rollcopy-cli -- info         # needs a connected, trusted iPhone
```

System packages are listed in the README (Building from source). Windows builds need MSVC (`ring`), so
from Linux, Windows-only code (`cfg(windows)`) is compiled and tested only by CI (Windows): say so when a
change touches it. Release steps: docs/NOTES.md, "Build, CI and release".

## Rules

- **Never write to, rename or delete anything on the phone.** Device access is read-only by design
  (`MediaFs` exposes list/stat/read only). Don't add write paths; don't run tools that modify the device.
- **No personal data in the repo**: no real device names, UDIDs, serials, photos, file lists, place names
  or counts from someone's library, in code, tests, docs or commit messages. Use neutral examples
  (`My iPhone`, `IMG_0001.HEIC`, `1 Example Street`).
- Keep UI code thin; logic belongs in the headless crates with unit tests. The queue runs against a
  fake phone (`MediaRead`/`Opener`, see `crates/rollcopy-queue/tests/queue.rs`); use it for queue changes.
- No `unwrap`/`expect` outside tests unless it's a true invariant, marked `#[expect(..., reason = ...)]`.
- App logging goes through `applog!` (stderr + `rollcopy.log`); never log device names, serials, names of
  photos and videos, or full paths (they hold the computer's user name; people paste logs into issues).
- Pin `gpui-kit` exactly; gpui is pre-1.0.
- Keep `docs/PLAN.md` up to date when a decision or finding changes.
