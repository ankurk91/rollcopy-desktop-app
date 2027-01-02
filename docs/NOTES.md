# Rollcopy — engineering notes

Findings, gotchas and quirks learned while building and testing Rollcopy, so the context survives a lost
chat or a new machine. [PLAN.md](PLAN.md) holds the plan and the decisions; this file holds the "why is
it like this" details. Keep both up to date. No personal data here (see [AGENTS.md](../AGENTS.md)).

## Ground rules that shaped the code

- **Read-only towards the phone.** `MediaFs` only lists, stats and reads; files are opened `RdOnly`.
  This is also why music and "import into iPhone" are out of scope (see the end of this file).
- **No personal data in the repo** — not in code, tests, docs, screenshots or commit messages.
  Screenshots are blurred (device name, dates, places, albums) and saved as compressed JPEG.
- **Stage commits by path.** A `git add -A` once pushed a private blog draft; history had to be
  rewritten. `.gitignore` now ignores `docs/blog-*.md` and `*.draft.md`.

## iPhone, usbmuxd and pairing

- usbmuxd 1.1 pairs by itself when it has no pair record; the app waits 20 s for that before sending its
  own pair request, or the two race and the phone shows Trust twice.
- Only usbmuxd's "no record" answer means *not paired*. Treating any `get_pair_record` error (socket
  hiccup) as unpaired caused needless re-pairing and a new Trust prompt (audit REL-08).
- `InvalidHostID` = a stale record (the phone forgot this computer): re-pair.
- Saving the pair record can be refused while usbmuxd is busy: delete and retry.
- A locked phone keeps serving AFC if it was unlocked once since boot. "Unlock your iPhone" is only
  shown when the phone actually refuses.
- Every device call has a deadline: AFC open/read/stat/list 30 s, `Session::open` / `media()` 15 s, and
  the queue adds a 45 s backstop (`Opener::timeout`). Without them a silent phone hung a job or the
  reconnect probe forever (audit NEW-02, REL-05).
- After a read error while the phone is still listed, the queue re-opens it every 2 s and resumes by
  itself (REL-04).
- usbmuxd itself can delete a good pair record: after a quick unplug/replug (the phone attached and
  detached within 70 ms), its preflight logged "The stored pair record for device … is invalid. Removing."
  (usbmuxd 1.1.1, 2026-12-28). The next plug-in asks for Trust again; Rollcopy's guide handles it (one
  prompt, paired in seconds, also with the file manager open). If a user reports "it asked me to Trust
  again", this is the likely reason: `journalctl -u usbmuxd` shows it.
- A rejected pair record (`InvalidHostID`; tested 2026-12-28 by changing `HostID` in the local record):
  the guide re-pairs by itself and connects once the phone is unlocked. Over three runs iOS 27.3 showed
  the Trust prompt once and twice not at all: the new record has new keys but the same `SystemBUID`, and
  iOS seems to remember the computer by that, at least for a while. While the phone was locked, each
  retry used to flip the guide between "waiting for Trust" and "locked"; it now stays on "locked".
- usbmuxd 1.1.1 can write a pair record and still answer `SavePairRecord` with an error code when a
  record existed before. Rollcopy showed a 2 s "failed" until it learned to read the record back and
  compare `HostID` (`session.rs`, `saved`).
- The file manager (gvfs) opens the iPhone two ways: `gphoto2://` (PTP, the camera interface) and
  `afc://`. On an iPhone 15 with a large library, Nemo's `gphoto2://` listing fails after ~36 s ("Failed to
  get folder list: -10: Timeout reading from or writing to the port"), also after a replug with nothing
  else running: libgphoto2 lists every object first. `afc://` lists at once. Rollcopy copies normally
  meanwhile (2026-12-28). Not ours to fix; if users ask, it's gvfs/libgphoto2.
- In VirtualBox the user must be in the `vboxusers` group, and a USB filter for vendor `05ac` is needed
  because the iPhone re-enumerates when Trust is tapped.

## Photos library (Photos.sqlite)

- Copy `Photos.sqlite` and `-wal` off the phone, never `-shm`. Stat both before and after copying and
  re-fetch (up to 3×) if iOS changed them; then `wal_checkpoint(TRUNCATE)` and `quick_check` on the
  local copy (REL-07). The copy is deleted right after reading (privacy, SEC-02).
- Columns are detected at runtime (schema changes between iOS versions). Fields used: `ZDIRECTORY`,
  `ZFILENAME`, `ZKIND` 0/1, `ZHIDDEN`, `ZTRASHEDSTATE`, `ZFAVORITE`, `ZLATITUDE`/`ZLONGITUDE` (**-180
  means no location**, not NULL), time zone offset in `ZADDITIONALASSETATTRIBUTES`, `ZIMPORTEDBYDISPLAYNAME`
  (source app), camera/lens in `ZEXTENDEDATTRIBUTES`, place name in `ZREVERSELOCATIONDATA` (an
  NSKeyedArchiver plist), albums through a join table found by `Z_<n>ALBUMS`/`Z_<n>ASSETS` columns
  with `ZKIND = 2`, edit time in `ZADJUSTMENTTIMESTAMP`. Captions in `ZASSETDESCRIPTION.ZLONGDESCRIPTION`,
  joined on `ZASSETATTRIBUTES` = `ZADDITIONALASSETATTRIBUTES.Z_PK` (not the asset's pk). Keywords in
  `ZKEYWORD.ZTITLE`, through a `Z_<n>KEYWORDS` table whose other column points at
  `ZADDITIONALASSETATTRIBUTES` too (`Z_<n>ASSETATTRIBUTES`). The join tables' numbers move between
  iOS point releases (`Z_34ASSETS`/`Z_53KEYWORDS` on 27.0, `Z_35ASSETS`/`Z_54KEYWORDS` on 27.3).
- Anything the reader expects and doesn't find is logged once per load (`Photos.sqlite: not found:
  ZASSET.ZHIDDEN, …`, names only; the CLI's `library` prints it too). A clean load logs "every expected
  table and column found".
- New iOS: copy `Photos.sqlite` (+ `-wal`) off the phone, checkpoint it, and save the `CREATE TABLE`
  statements of the tables the reader uses as `crates/rollcopy-library/tests/fixtures/photos-ios<N>.sql`
  (no rows, no indexes or triggers; check it holds nothing else); add it to `LAYOUTS` in
  `tests/ios_layouts.rs`. Delete the copy.
- The phone's Photos search index is `PhotoData/Caches/search/leo.sqlite` (not `psi.sqlite` on iOS 27):
  `items.identifier` = `ZASSET.ZUUID`, `items.lexeme_ids` = little-endian u32 ids into `lexicon`.
  `lexicon_fts` uses Apple's own `LEONLTokenizer`, so don't query it (SQLite errors "no such
  tokenizer"); read `lexicon` directly. Undocumented: treat it as optional (PLAN §3).
- Edited items: the rendered version is at `PhotoData/Mutations/<dir>/<stem>/Adjustments/FullSizeRender.*`.
- Thumbnails: the phone's own `PhotoData/Thumbnails/V2/<dir>/<file>/5005.JPG` (480×360 photos,
  640×360 videos). Anything larger than ~300 px on screen looks soft; full-size needs the original.
- Names from the phone become local paths: items whose folder/file names aren't plain (`..`, absolute,
  separators) are dropped at load (WIN-09).
- iOS reuses `IMG_0001`–`IMG_9999` across `DCIM/1xxAPPLE` folders.

## Copying and destinations

- A file counts as an item's copy only if its mtime equals the capture time (Rollcopy sets it; 2 s and
  quarter-hour slack for FAT). Other files with the same name are never touched; the item goes to
  `IMG_0057 (2).JPG` (REL-01). Undated items can't be told apart.
- Each job writes `.rollcopy-<pid>-<n>-<name>.part` beside the destination; queued jobs reserve their
  path. Leftover `.part` files are swept when that folder is written again: last written before this
  Rollcopy started (the instance lock rules out another of the same user) and over 10 minutes ago (in
  case Rollcopy on another computer shares the folder). By the file's time on both platforms, not the
  process id: Windows can't look one up, a pid on another computer means nothing here, and Flatpak
  gives each run its own pid list. A folder with a younger leftover is checked again on its next write,
  so a crash and a quick restart don't leave a multi-GB file for good (review #28).
- The final move is no-clobber (`renameat2 NOREPLACE` or link+unlink). GVFS shares (`/run/user/…/gvfs`),
  sshfs and some FUSE drivers support neither, so it falls back to a plain rename when nothing is there
  (NEW-01).
- iCloud-only originals ("Optimize iPhone Storage") show up in DCIM as 0-byte files. This comes from another
  iPhone copier's code, not from a phone here (none with iCloud Photos to test on). Before, a 0-byte
  source passed the size check (0 == 0), was saved empty and then counted as copied, so *Copy new*
  skipped it for good; conversions failed with decode errors. Now `job::run` stops with
  `JobError::OnlyInIcloud` right after the stat, before any folder or file is made, and the job ends as
  `JobState::OnlyInIcloud`. An empty file with the item's time at the destination doesn't count as a copy
  (`layout::is_empty_copy`): it is overwritten in place without a conflict prompt, and it doesn't block the
  name (so the real copy doesn't go to `(2)`).
- Free space is checked before each item; a full disk pauses the queue instead of failing every item.
- Cancel sets a flag that kills ffmpeg (checked every 20 ms) and stops the HEIC encoder, then aborts the
  task; `spawn_blocking` work can't be aborted otherwise (NEW-03).
- Cancelling the last items also ends a pause (by hand, full disk or phone gone): with nothing left, the tray
  would otherwise still offer Resume, and the next copy would wait for it.
- One instance per session: `flock` on `~/.local/state/rollcopy/rollcopy.lock` plus the D-Bus name
  `io.github.ankurk91.rollcopy-desktop-app`; a second launch calls `org.freedesktop.Application.Activate` (REL-03).

## Conversion

- **HEIC: heifer** (pure Rust, `forbid(unsafe_code)`, MIT or Apache-2.0), pinned exactly, on Linux
  and Windows. Linux used libheif 1.23 (bundled through `libheif-rs`; Ubuntu 24.04's 1.17 failed on
  some iPhone HEICs) until heifer matched it: no C code to keep patched, no cmake or libde265 in the
  build, about 5× faster. Checked on a whole iPhone 15 camera roll (originals and edits) and 43 public samples
  (iPhone X to 17 Pro Max, 48 MP, all 8 orientations, screenshots with alpha): all decoded, same size
  and rotation, ICC and EXIF byte for byte equal, and brightness equal (BT.601 luma PSNR ≥ 55 dB), so
  the HEVC pictures match. Colour differs at sharp edges (RGB PSNR 36–58 dB), where each fills in the
  half-resolution colour planes its own way; not visible at 3× zoom. A cut-off file is an error, never a
  panic. Not yet seen: a 10-bit HEIC. The comparison test (`heifer_matches_libheif_on_real_photos`, with
  libheif as an optional dependency) is in git history, for a heifer upgrade that needs checking again.
- EXIF orientation is reset to 1 because heifer already rotates the pixels; the Display P3 ICC profile is
  kept or colours look washed out.
- A HEIC with colour tags (`nclx`) but no ICC profile (saved by other apps or cameras; iPhone camera
  photos have a profile) is converted to sRGB with `decode_srgb_rgba8`: kept as coded, a JPG without a
  profile is read as sRGB, and Display P3 came out up to 60 levels off, HDR (PQ) far more. libheif had
  the same gap. Colours heifer can't convert stay as coded (`with_fallback_to_coded_color`) (review #29).
- **iPhone video is HDR:** HEVC Main 10, HLG, BT.2020, Dolby Vision 8.4. The default is a lossless
  remux (`-c copy -tag:v hvc1`, video + audio only), which drops the Dolby Vision box and keeps HLG.
  Celluloid/mpv may show it black and white; VLC, Android and iPhone play it fine.
- **H.264 option:** software path is zscale + `tonemap=hable` + libx264. GPU path: `tonemap_vaapi`
  refuses iPhone HLG (HDR10-with-metadata only), and full-GPU chains fail on ffmpeg 6.1/Mesa. What works
  is CPU decode → `libplacebo` (Vulkan, Hable) → `h264_vaapi` QP 24: ~40% faster, a tenth of the CPU,
  same look. Hardware decode made it *slower* (frame copies). Used only if a one-time trial encode works.
- ffmpeg runs get time limits (remux max(120 s, 4× length), H.264 max(600 s, 20×), ffprobe 60 s).
- The ffmpeg `.part` output name doesn't end in `.mp4`, so always pass `-f mp4`.

## Desktop integration (Linux)

- **Notifications on Cinnamon** vanish instantly if the sender's D-Bus connection closes
  (`_onNameVanished`): use one long-lived zbus connection.
- **Kinds from Photos.sqlite** (iOS 27): slo-mo is `ZKINDSUBTYPE` 101 on a video; `ZDEPTHTYPE` is 1 on
  Portrait photos (Live Portraits too) and 2 on Cinematic videos. The DCIM fallback knows none of them.
- **Tray:** StatusNotifierItem via `ksni`; Cinnamon needs xapp-sn-watcher, GNOME the AppIndicator
  extension. The icon is a flat one-colour glyph (`packaging/icons/tray.svg`) recoloured for the system's
  light or dark setting (the portal's colour scheme), not the app's theme: a dark desktop with
  Rollcopy set to light drew a dark icon on Mint's dark panel. The full-colour icon was mush at
  16–22 px. Panels don't tell apps their own colour.
- **GNOME on Wayland has no server-side decorations**: the app draws its own title bar (gpui-component
  `TitleBar`) when `window.window_decorations()` is `Client`. Gotchas: the window-button icons
  (`WindowClose/Minimize/Maximize/Restore`) must be registered in `icon_assets!` or the buttons draw
  nothing; the shadow margin of `window_border` showed as a solid grey band under software rendering
  (VMs), so shadow size is 0. `ROLLCOPY_CSD=1` (debug builds) forces this look on X11 for testing.
- **Opening files:** `xdg-open` exit code 4 means no app could open it. A fresh Ubuntu may have no video
  player at all, or one whose GStreamer lacks codecs (`gstreamer1.0-libav`); the app checks
  `xdg-mime query default` and the libav plugin and explains.
- **Show in folder:** `org.freedesktop.FileManager1.ShowItems` selects the file in Nautilus and
  Dolphin, but on Mint the service belongs to `nemo-desktop`, which starts `nemo <file>` and took ages
  to show a window, so with Nemo the folder is opened instead (checked via the service owner's
  `/proc/<pid>/comm`).
- **A stuck Nemo blocks every "open folder":** the first `nemo` owns `org.Nemo`; later launches hand
  their request to it and exit. If that one hangs (seen once, no window, main thread waiting), nothing
  opens until `nemo -q`. Not Rollcopy's doing (a Nemo started from a shell hung the same way).
- **Opening HEIC:** Mint's Xviewer (and other viewers) can't read HEIC; *Open* converts to JPG first.
- **Clickable notifications:** send a `default` action and listen for `ActionInvoked` on the same
  long-lived connection; keep a small id → action map. Simulated clicks:
  `dbus-send --type=signal /org/freedesktop/Notifications org.freedesktop.Notifications.ActionInvoked uint32:<id> string:default`.
- **Old copy shadowing a new install:** `packaging/linux/install-local.sh` puts a binary in `~/.local/bin` and a
  menu entry in `~/.local/share/applications`, both ahead of the .deb's. Use `--uninstall`.

## Flatpak

- App id `io.github.ankurk91.rollcopy-desktop-app` (until 0.7.0: `io.github.ankurk91.Rollcopy`): Flathub's
  `appid-url-not-reachable` lint wants `github.com/<user>/<last part>` to answer 200, no redirect. A dash is only
  allowed in the last part; the D-Bus object path uses underscores.

- A sandbox only sees the usbmuxd socket that existed when it started; usbmuxd replaces it on every
  re-plug, and Flatpak won't expose `/run`. Hence the relay started through the portal
  (`flatpak-spawn`, no `--host`) in a fresh sandbox; details and test results in FLATPAK.md.
- `flatpak-spawn --watch-bus` did not stop the spawned helper when the caller exited (2026-11-26);
  the relay watches a lock the app holds instead.
- zbus 6 + `xdg-dbus-proxy` < 0.1.6 (Ubuntu 24.04, Mint 22): "Invalid message header read" and every
  session-bus connection drops. Stay on zbus 5 until hosts have 0.1.6.
- ksni in Flatpak: `disable_dbus_name(true)`, or the watcher answers ServiceUnknown.
- `org.flatpak.Builder` runs sandboxed: give it `--filesystem=<dir>` for the manifest, the build and
  state dirs, or it can't see them.

## gpui / gpui-kit quirks

- Pin `gpui-kit` exactly (`=1.0.0`, which pins Zed's crates.io `gpui =0.3.0`; up to 0.13 it used the
  `gpui-pre` snapshot). 0.13 → 1.0 needed no code changes; the quirks below were re-checked on 1.0
  (2026-12-16).
- Since gpui-kit 0.13 `open_window` returns a `Task`: the window exists only once it finishes, so
  anything that needs the window (its id, a handle in a global) goes in a spawned task after `.await`.
  Since 0.11 `WindowBounds::centered` takes `Option<DisplayId>` first (`None` = the default display).
- Reading an entity while it's being updated panics ("already being updated"): pass state in instead
  of reading the view inside its own render/listener.
- A panic on the UI thread, including in a `cx.spawn` task, ends the process (exit code 101) after the
  panic hook has run; gpui doesn't catch it. A panic in a tokio task only ends that task, silently unless
  its `JoinHandle` is awaited, which is why the phone thread's main tasks are watched (`spawn_watched`).
  Checked on Linux (X11) with `ROLLCOPY_DEBUG_PANIC` (2027-01-01); not yet on Windows.
- The NumberInput triggered an a11y `set_focus called more than once` panic in debug; dependencies are
  built with `debug-assertions = false` and a dropdown replaced the number box.
- `use gpui_kit::*` imports gpui's `test` macro: in test modules import names explicitly, never `super::*`.
- `uniform_list` needs equal row heights; variable rows (section headers) need `list`. The grid uses
  `list` over `sections::Row`s (month headings + tile rows); `ListState::reset` scrolls to the top, so
  after a layout-only change (zoom, resize) the focused item is scrolled back into view.
- Element `on_scroll` runs in the bubble phase, after a scrollable child has used the wheel; Ctrl+scroll
  zoom registers a capture-phase `window.on_mouse_event` from a `canvas`.
- Window-wide key bindings fire while typing in a text box unless scoped: grid keys use the context
  `Rollcopy && !Input`.
- `img()` sizes itself from the image's aspect ratio and grew past its box: the viewer computes the
  image box itself. gpui applies EXIF orientation when it decodes a file, but viewer copies are made
  upright anyway (and a `RenderImage` built from pixels has none).
- gpui draws images with bilinear sampling and no mipmaps (`wgpu_renderer.rs`, `mip_level_count: 1`):
  a 3000 px photo shown at 1000 px looks soft and grainy. The viewer draws a copy scaled to the exact
  screen size with Lanczos (`rollcopy_convert::screen_image`, BGRA for `RenderImage`); gpui snaps
  image bounds to device pixels, so that lands 1:1.
- `img(path)` loads into gpui's app-wide asset cache and is never released. Use a
  `RetainAllImageCache` (`.image_cache(&entity)`) for large images and drop it when done;
  `RenderImage`s you made need `cx.drop_image`.
- `cargo fmt` reflows code; scripted edits must match the formatted text.
- The settings component sizes dropdown buttons by their label; long labels run off the window.
- gpui can't hide a window on Linux; "close to tray" minimises it.

## Build, CI and release

- System packages: see README (Building from source) and `packaging/linux/ci-deps.sh`; CI also installs
  ffmpeg so the video tests run.
- `rust-version` is 1.100, the oldest tested: gpui uses `drop_guard`, which Rust 1.98 still calls unstable
  (checked 2026-12-30). Builds use current stable.
- `gpui-kit` is pinned exactly, but its own dependencies (gpui-base, the gpui-fast platform crates) aren't:
  a plain `cargo update` moves them too (on 2026-12-31 gpui-base 1.0 → 1.2 and a new X11 input-method
  layer). Update other crates by name and move the gpui family only together with a gpui-kit upgrade.
- resvg is held at gpui's version, so one copy is built (it only draws the tray icon).
- One crypto library: `ring`. idevice uses it for pairing TLS, and ureq (update check) gets ring's
  provider in `update.rs`, since ureq 3.6 defaults to aws-lc-rs (C, cmake). rustls 0.23.48 deprecated
  ring's provider (no post-quantum key exchange); if a later rustls drops it, idevice and ureq move
  to aws-lc-rs together. Check `cargo tree -i aws-lc-rs` is empty after updates.
- Actions use major-version tags. Dependabot opens security fixes only (2026-12-16): version updates
  are off, because updates are tested locally (zbus 6 came as a grouped PR that didn't build and would
  have broken the Flatpak on hosts with `xdg-dbus-proxy` < 0.1.6). Security updates are a repository
  setting; "critical only" is a Dependabot rule in the repository settings, not in `dependabot.yml`.
- Release: push a `vX.Y.Z` tag matching Cargo.toml → build job (read-only token) → publish job (attests
  provenance, creates a **draft**). The draft is published by hand; "Check for updates" only sees
  published releases. Bump the version in Cargo.toml, README install commands and the AppStream
  metainfo `<releases>`.
- Before each release, check heifer's releases for fixes (it decodes HEICs other people sent: WhatsApp,
  AirDrop). It's pinned exactly, so a fix needs a bump; convert a month of real photos with the new
  version before releasing it. ffmpeg comes from the system and gets distro updates.
- FlatPark picks up each published release by itself (it needs `rollcopy-<version>-x86_64.tar.gz` in the release);
  see FLATPAK.md "Releases". Only a changed tarball layout needs a FlatPark PR first.
- AppImage: appimagetool only reads `*.appdata.xml`, so the metainfo is copied under that name.
- Checking release status: `gh api repos/<owner>/<repo>/releases/tags/<tag>` (a drafts-blind login can
  miss drafts in the list).

## Screenshots for the README

- Never ship real names, dates or places. Rather than blurring, replace the text: measure the
  text's ink box, find the Ubuntu Sans size whose rendering of the old text has the same width, paint
  the box with the background colour and draw the new text at the same origin. Pick replacement
  names of the same width (e.g. a neutral first name) so icons don't shift. Save as JPEG ~82 quality
  and bump the `?v=N` on the README link so GitHub's image cache refreshes.
- Photos: swap each picture for a free-licence stock photo (picsum.photos serves Unsplash ones by id), never
  one from an image search. Grid tiles are 114 px (a 2 px border around 110 px of picture) on a 122 px pitch.
  Redraw the marks as the app does: a 20 px disc or pill of black at 55 %, 6 px in from the tile's edge,
  with the Lucide SVG at 12 px. At stroke width 2.6 (not 2) it matches gpui's heavier small icons.

## Keeping the computer awake

- While copies run and the queue isn't paused, `awake.rs` blocks sleep (not the screen): sleep drops
  USB and would leave the queue paused until someone wakes the computer. Linux: a logind `sleep`
  inhibitor, held as an fd (`systemd-inhibit --list` shows it); in Flatpak, where the system bus
  isn't reachable, the Inhibit portal's Suspend flag (not tested in a Flatpak yet). Windows:
  `SetThreadExecutionState` via `keepawake`, on a thread of its own, because that state belongs to
  the thread that set it. `keepawake` isn't used on Linux: it brings a blocking zbus with its own
  runtime and has no portal support.

## Windows

Checked by `.github/workflows/ci-windows.yml` on pushes to main and PRs, like `ci-linux.yml`; zip and
installer built by `release.yml` (no local Windows toolchain: `ring` needs MSVC's tools); tested in a
Windows 11 VM with USB passthrough.

- **Phone access needs Apple Devices** (Microsoft Store) or iTunes: it installs Apple Mobile Device
  Service, which idevice reaches on 127.0.0.1:27015 (`UsbmuxdAddr::default()` on Windows). Without it
  Windows only sees the phone as a camera. Trust works as on Linux.
- **Windows 10 22H2 or 11:** the installer's `MinVersion=10.0.19045` (build 19045 is 10 22H2), since
  Apple Devices needs it too. Windows 10 isn't tested yet.
- **Title bar in Rollcopy's theme:** Windows' own follows the system light/dark setting, not Rollcopy's,
  so both windows ask gpui to hide it (`TitlebarOptions::appears_transparent`) and draw gpui-component's
  `TitleBar`. Windows keeps the frame and shadow; the buttons and the drag area are marked as
  window-control areas, so Windows itself minimises, maximises, closes (the same close as before, to
  the tray during a copy), shows snap layouts and maximises on a double-click.
- **Nothing inside that `TitleBar` can be clicked on Windows:** its whole content is the drag area
  (`WindowControlArea::Drag`, a caption hit-test), so Windows takes every click there. The toolbar's
  buttons did nothing when it sat in the title bar, as it does on GNOME/Wayland. On Windows the title
  bar holds only the icon and name, with the toolbar as a row below it.
- **"Is the phone service there?"** is a connect to 127.0.0.1:27015 (async in the watcher, 300 ms at
  most). Installed but not running looks like not installed, so the guide says "Install or open Apple
  Devices". The Store version's service isn't listed in Services, so the docs don't send people there.
  It starts at boot without opening the app; terminating the app (Settings → Apps → Advanced options)
  stops it, and the guide then shows.
- **Static C runtime** (`.cargo/config.toml`, Windows target only): a fresh Windows has no
  `VCRUNTIME140.dll`, and the exe exited silently with STATUS_DLL_NOT_FOUND (-1073741515).
- **Flushing a file opened read-only fails on Windows** (access denied); Linux allows it. Settings
  never saved until `config::save` flushed through the handle that wrote the file.
- **Transparent window background hides the native title bar** (no title, buttons only on hover), so
  Windows asks for an opaque one. gpui colours the native title bar by Windows' light/dark setting,
  not Rollcopy's theme; following the app theme means drawing the title bar ourselves.
- **A path through a file reads as "not found" on Windows** (Linux: "not a directory"), so a file in
  the place of a year folder fails at the write instead of the name check.
- **Windows-only paths:** tray with `tray-icon` (must live on gpui's main
  thread, which runs the message loop; colour from the taskbar's `SystemUsesLightTheme`, not the app
  theme), toasts with `tauri-winrt-notification` (under Rollcopy's AppUserModelID when installed,
  else PowerShell's), single instance over a 127.0.0.1 port named in the state folder, files and
  folders opened with Explorer (whose exit code means nothing, and which misreads `/` in a path, so a
  phone folder like `DCIM/100APPLE` is joined part by part), free space with
  `fs4`, `windows_subsystem = "windows"` (no console window) and `CREATE_NO_WINDOW` for ffmpeg.
- **ffmpeg on Windows is the user's to install** (`winget install -e --id Gyan.FFmpeg`; plain `winget
  install ffmpeg` finds nothing), not bundled. On every platform, without ffmpeg videos are copied as
  `.MOV` (`rollcopy_library::set_mov_to_mp4(false)` at startup) rather than read from the phone and
  failing; a banner (closable for good) and the Videos preference give the platform's install command
  (`sudo apt install ffmpeg` on Linux, where only AppImage and source builds can lack it).
  A video copied as `.MOV` that way still counts as copied once ffmpeg is installed: `find_copy`
  also looks for the `.MOV`, with the original's time and size.
- **HEVC on Windows** needs the Store's *HEVC Video Extensions* (paid; PC makers sometimes ship a free
  `…Extensions` variant). *Open* on a video checks for either package under HKCU's AppModel
  `Repository\Packages` key, and for a default player with its own decoders (VLC, mpv, PotPlayer,
  MPC-HC/BE, from the `FileExts\.<ext>\UserChoice(Latest)` ProgId), and gives a hint when neither is
  there, as Linux does for missing GStreamer codecs.
- **OneDrive:** with folder backup on, Pictures (the default base folder) is in OneDrive. A banner
  says so when the base folder is under `%OneDrive%`, `%OneDriveConsumer%` or `%OneDriveCommercial%`,
  with *Choose another folder*; the default isn't changed behind the user's back.
- **Tray colour** follows the taskbar setting, read every 3 s: Windows changes it without telling the
  app. Commands are shown in Consolas: Windows has no `monospace` font alias.
- **Disk space and leftovers on Windows:** jobs on one drive share its free space (the volume serial
  number, through `winapi-util`). Leftover `.part` files: see "Copying and destinations".
- **Folder names on Windows** also avoid `< > : " | ? *`, trailing dots and spaces, and reserved names
  (`CON`, `LPT1.txt`…). Linux keeps its rules, so earlier copies are still found.
- **Installer** (`packaging/windows/rollcopy.iss`; release.yml installs Inno Setup 7.1.1 with winget,
  `JRSoftware.InnoSetup.7 --version 7.1.1`, into a folder of its own; the runner's own Inno Setup is 6):
  a 64-bit installer, per user, no admin prompt, `%LOCALAPPDATA%\Programs\Rollcopy`, Start Menu entry.
  Setup and Uninstall check the named mutex `ankurk91.Rollcopy` (`AppMutex`), which the app holds while
  it runs (`single-instance` crate; `CreateMutexW` itself would need unsafe code), and ask the user to
  quit Rollcopy first: it may sit in the tray, and it doesn't close during a copy. It registers the
  toast sender `ankurk91.Rollcopy` under `HKCU\Software\Classes\AppUserModelId` (name and icon) instead
  of putting an AppUserModelID on the shortcut: a shortcut id the process doesn't also claim splits a
  pinned taskbar button from the running window, and claiming it needs an unsafe Win32 call. The app
  uses that id when the key exists, else PowerShell's (the zip).
- **Releases** add `rollcopy-<version>-windows-x86_64.zip` and `…-setup.exe` (release.yml); a release
  needs both the Linux and the Windows build. No code signing (no budget), so SmartScreen warns
  on first run.
- **Not done yet:** code signing.

## Ideas checked and turned down

- **Music:** stored under `iTunes_Control/Music/Fxx/` with scrambled names, metadata in a separate media
  database, and Apple Music downloads are DRM-protected. Out of scope.
- **Import into iPhone:** needs writing to the phone (against the read-only rule), and files dropped in
  `DCIM` don't appear in Photos; the real path is Apple's private sync protocol. Out of scope.
- **In-app OSM map:** OSM raster tiles are allowed for light desktop use (named User-Agent, cache 7 days,
  attribution, no prefetch) but leak the photo's area; a "Open in Google Maps" link was chosen instead.
- **Wi-Fi (built and dropped, 2026-12-11):** a working version (iOS 27.2.1) was tested on the phone and
  removed, because the connection only lasts while the screen is on. What it took:
  - Allow it once by cable: set `EnableWifiConnections` (domain `com.apple.mobile.wireless_lockdown`, what
    Finder's "Show this iPhone when on Wi-Fi" sets; iOS has no switch for it). Without it, port 62078 is
    open but every request is dropped. This would have been the one write to the phone.
  - Keep a copy of the pairing (`0600`): usbmuxd 1.1.1 doesn't list network devices, its socket is gone
    once the phone is unplugged, and `/var/lib/lockdown/*.plist` is `0644` (readable by any local user).
    Connect with idevice's `TcpProvider` (features `tcp`, `heartbeat`, `mdns`).
  - Answer the heartbeat (`com.apple.mobile.heartbeat`, Marco → Polo); without it AFC closes on the
    first request.
  - Find the phone: Bonjour `_apple-mobdev2._tcp` with `mdns-sd`, matched by the `authTag` TXT values
    (one per trusted computer; mdns-sd renames repeats `authTag#1`, `authTag#2`), or the last address.
    Unplugged, the phone was often silent on Bonjour; "Private Wi-Fi Address" rules out MAC lookups.
  - Speed: cable 38.8 MB/s; Wi-Fi 0.7 MB/s on weak 2.4 GHz, 7.7–22 MB/s on 5 GHz; about 5 ms per request
    against 0.4 ms by cable.
  - **Why it was dropped:** when the screen turns off on battery, iOS sends "SleepyTime" on the heartbeat
    and closes every connection within a second; a phone with its screen off doesn't answer TCP at all.
    Waking the screen (no unlock needed) brings it back, so copies kept stopping and starting. Not
    tried: whether it stays up on a charger (Apple's Wi-Fi sync is meant for a phone on power), keeping
    the screen awake, or resuming files mid-way.
  - Also learned: connecting only after a click (never on startup) was needed so that opening the app
    can't quietly read a phone unlocked nearby; and the prototype panicked once on the switch from Wi-Fi
    back to the cable (not investigated).
