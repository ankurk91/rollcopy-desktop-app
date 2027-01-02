# Rollcopy — plan

> Plug in your iPhone, pick photos and videos, and get Android/PC-friendly files on your laptop.

Status: **v0.14.0** (2026-12-31), released as `.deb`, AppImage and a portable tarball (also on FlatPark), and
for Windows as an installer and a zip.
This file is the current design and its decisions. How things were found, and the gotchas, are in
[NOTES.md](NOTES.md); Flatpak details are in [FLATPAK.md](FLATPAK.md).

---

## 1. Name

**Rollcopy**: copy your camera roll. It avoids Apple trademarks ("i…", "iPhone"); "iPhone" appears only in
descriptions. Binary `rollcopy`, app id `io.github.ankurk91.rollcopy-desktop-app` (Flathub wants the id to
match the repo `github.com/ankurk91/rollcopy-desktop-app` exactly). Settings live under `rollcopy` folders,
not the app id. Licence: MIT.

## 2. Scope

| In | Out |
|---|---|
| Ubuntu 24.04+ / Linux Mint 22+, X11 and Wayland, amd64; Windows 11 or 10 22H2 x64 (installer or zip, needs Apple Devices; ffmpeg optional, user-installed; see NOTES.md) | macOS; Windows code signing (not yet) |
| iPhone / iPad over a USB cable | Wi-Fi (built and dropped: the phone disconnects when its screen turns off; NOTES.md), iCloud Photos download; Android phones (not planned, ever) |
| Browse, search, preview, inspect, copy | Deleting from or writing to the phone (§2a, §12) |
| HEIC → JPG, MOV → MP4 on copy; Live Photos as stills (motion optional) | Editing photos, music, importing into the phone |
| Device info, connection guide, tray icon, notifications | Auto-installing updates |
| Preferences, About, Check for updates, `.deb` / AppImage / tarball / Flatpak | |

## 2a. Hard rule: never lose data on the phone

Rollcopy is **read-only towards the iPhone**:

- AFC is only used to list, stat and read. The device wrapper (`MediaFs`) has no write, rename, remove or
  mkdir, so the rest of the app can't call them.
- `Photos.sqlite` and its `-wal` (never `-shm`) are copied to the laptop and opened there. Both are stat'ed
  before and after, and fetched again (up to 3×) if iOS changed them. The copy is checkpointed, checked with
  `PRAGMA quick_check`, read and deleted.
- Services used: lockdown (device info), AFC (read), battery and disk-usage queries, and pairing (which only
  adds a trust record, as tapping Trust does for Finder).
- On the laptop, a copy never destroys an existing file unless the user chose overwrite, and then only at
  the final rename (§7).

## 3. What the cable gives us

| Protocol | Use |
|---|---|
| **PTP** (the "iPhone" in the file manager) | **Not used**: photos only, slow, Live Photo clips fail, no metadata. |
| **AFC over usbmuxd + lockdown** (as `ifuse`, `ideviceinfo`) | **The only route**: raw `DCIM/`, the Photos database, edited versions, thumbnails, device info. |

**Device info (lockdown):** `DeviceName`; `ProductType` → bundled model-name table; `ProductVersion` /
`BuildVersion`; `com.apple.disk_usage` (`TotalDiskCapacity`, `TotalDataAvailable`); `com.apple.mobile.battery`
(`BatteryCurrentCapacity`, `BatteryIsCharging`); `SerialNumber`, `UniqueDeviceID` (under "Details");
`com.apple.mobile.backup` `CloudBackupEnabled` (hint).

**Per item, from `PhotoData/Photos.sqlite`** (verified on iOS 27; columns are detected at runtime):

| Data | Source |
|---|---|
| Folder, file name | `ZASSET.ZDIRECTORY`, `ZFILENAME` (every row has a file; extra `DCIM` files are Live Photo `.MOV`s and `.AAE` sidecars) |
| Photo / video, size, length | `ZKIND` 0/1, `ZWIDTH`/`ZHEIGHT`, `ZDURATION` |
| Capture date | `ZDATECREATED` (seconds since 2001-01-01 UTC) + `ZADDITIONALASSETATTRIBUTES.ZTIMEZONEOFFSET` |
| Live Photo | `ZKINDSUBTYPE = 2`; the clip is the `.MOV` with the same stem and has no row |
| Screenshot | `ZKINDSUBTYPE` 10/102, or "Screenshots" as source app |
| Selfie | lens model contains "front" |
| Favourite, Hidden, Recently Deleted | `ZFAVORITE`, `ZHIDDEN`, `ZTRASHEDSTATE = 1` |
| Location | `ZLATITUDE`/`ZLONGITUDE` (**-180 = none**); street address from `ZREVERSELOCATIONDATA` (NSKeyedArchiver, `addressString`) |
| Edited | `ZADJUSTMENTTIMESTAMP`; render at `PhotoData/Mutations/DCIM/<dir>/<stem>/Adjustments/FullSizeRender.*` |
| Original size, source app | `ZADDITIONALASSETATTRIBUTES.ZORIGINALFILESIZE`, `ZIMPORTEDBYDISPLAYNAME` ("SpringBoard" = saved from iOS) |
| Camera EXIF | `ZEXTENDEDATTRIBUTES` (make, model, lens, ISO, aperture, shutter, focal length) |
| Albums | `ZGENERICALBUM` `ZKIND = 2`, via the join table with `Z_<n>ALBUMS` / `Z_<n>ASSETS` columns (found by name) |
| Caption | `ZASSETDESCRIPTION.ZLONGDESCRIPTION` on `ZASSETATTRIBUTES` = `ZADDITIONALASSETATTRIBUTES.Z_PK` |
| Keywords | `ZKEYWORD.ZTITLE` via the table with `Z_<n>ASSETATTRIBUTES` / `Z_<n>KEYWORDS` columns |
| Thumbnail | the phone's own `PhotoData/Thumbnails/V2/<dir>/<file>/5005.JPG` (480×360 photo, 640×360 video) |

**The phone's search labels** (optional): `PhotoData/Caches/search/leo.sqlite` (+ `-wal`). `items.identifier`
= `ZASSET.ZUUID`; `items.lexeme_ids` = little-endian u32 ids into `lexicon(lexeme_id, category, content)`.
Every non-empty word is attached to its item (scenes and objects, recognised text, people and pets, places,
dates, albums, captions, keywords); category numbers aren't relied on. Hidden and deleted items aren't in it.
It's undocumented: a missing file or unknown layout only means search works without it.

**Fallback:** if `Photos.sqlite` can't be read, the library is built from `DCIM/` with file dates. It finds the
same items and Live Photos but can't tell Recently Deleted or Hidden; the status bar says "from the DCIM folder".

## 4. Technology

| Need | Choice |
|---|---|
| UI | **gpui-kit =1.0.0** (gpui-component 1.0.0 + Zed's `gpui` =0.3.0 + Linux platform), pinned exactly |
| iPhone access | **idevice =0.1.68** (pure Rust): no default features; `ring`, `usbmuxd`, `pair`, `afc`, `device_info`, `diagnostics_relay`. Needs the system `usbmuxd`. |
| Async | tokio on background threads; results reach the UI over channels |
| Photos DB, history | `rusqlite` (bundled SQLite) |
| HEIC → JPG | **heifer =1.12.1** (pure Rust, Linux and Windows; matched libheif 1.23 on real photos, ~5× faster, no C code to keep patched) + `image` 0.25 |
| MOV → MP4 | system `ffmpeg` / `ffprobe` as subprocesses |
| Tray, notifications | `ksni` 0.3 (StatusNotifierItem); `zbus` 5, one long-lived connection |
| Preferences | `serde` + `toml` |
| Update check | `ureq` (rustls) + `semver` |
| Folder picker, opening files | gpui `prompt_for_paths` (XDG portal); `xdg-open` |

**Files:** `~/.config/rollcopy/config.toml` (preferences), `~/.local/state/rollcopy/` (`ui.toml`,
`history.sqlite`, `rollcopy.log`, `rollcopy.lock`, `crashed` after a crash), `~/.cache/rollcopy/thumbs/<udid>/`.

## 5. Connection guide

The window always shows exactly one next step, detected rather than guessed.

```
start ── usbmuxd binary missing ──────────► "Install usbmuxd" + copy command
  │      (the socket alone isn't proof: udev starts usbmuxd only while an Apple device is plugged in)
  ▼
list devices ── none ─────────────────────► "Plug in your iPhone with a cable"
  │          ── appears and vanishes in seconds ► "Try another cable or USB port (no hubs)"
  ▼
device found ── not paired ───────────────► "Unlock your iPhone and tap Trust"
  │          ── Don't Trust ──────────────► "Unplug and re-plug to ask again"
  │          ── 3 failed pair requests ───► "Couldn't pair: unplug and plug it back in"
  ▼
paired ── AFC refused (first unlock after boot) ► "Unlock your iPhone"
  ▼
Ready → device info → Photos library
```

- **Pairing:** usbmuxd 1.1 pairs by itself when it has no record, so with no record the app waits 20 s for
  usbmuxd before sending its own request (otherwise both run and the phone asks twice). A record the phone
  rejects (`InvalidHostID`) is re-paired at once; if usbmuxd refuses the save, the stale record is deleted and
  the save retried. Failing requests back off (2 s, 4 s) and stop after 3.
- **Locked phone:** once trusted and unlocked once since boot, AFC keeps working while locked, so the app
  only asks to unlock when the phone actually refuses.
- **During a copy:** a disconnect or I/O error **pauses** the queue ("Unlock your iPhone / reconnect") instead
  of failing items. If the phone is still listed, the queue reconnects every 2 s and resumes by itself;
  *Resume* retries at once. Each AFC call gives up after 30 s and counts as a disconnect.

## 6. Interface

```
┌ [Save to 📁]                                [Copy selected (n)] [Copy new (n)] ⟳ ⚙ ◐ GitHub ☰ ┐
├ Sidebar ─────┬ Library bar: title · Select all · Copy all ─────────────┬ Info ───────────┤
│ 🔍 Search     │ Copied/Not copied · sort · −━━●━━+ · ▦/☰ · ▯            │ preview          │
│ LIBRARY      │ month headings + thumbnail grid (or list)                │ name · type · date│
│ YEARS ▸ ▾    │                                                          │ Copy Open Show   │
│ ALBUMS       │                                                          │ DETAILS SOURCE   │
│ COLLECTIONS  │                                                          │ LOCATION COPY    │
│ 📱 phone card │                                                          │                  │
├ Transfer dock (while there are transfers) ──────────────────────────────────────────────┤
└ Status bar: what's on screen / selection / messages ·················· free space on disk ┘
```

**Look:** compact media library, graphite greys (dark) or light greys (light), thin separators, one purple
accent; the sidebar has a soft mint → pink → lavender gradient (a real blur of what's behind the window
works only on Windows 11 and KDE Wayland, so none). Every colour is in `crates/rollcopy-app/src/palette.rs`; `theme.rs` maps it onto gpui-component's
tokens. Follows the system light/dark setting unless one is picked. Under client-side decorations (GNOME
Wayland; tested on Ubuntu 26.04 in VirtualBox) the app draws its own title bar, with the toolbar in it. On
Windows it draws a slim one in its theme (icon, name, Windows' buttons) above the toolbar.

**Toolbar:** *Save to* field (per device, default `~/Pictures/Rollcopy/<device name>/`, 📁 picks another);
Copy selected, Copy new (everything not yet copied, never Hidden or Recently Deleted; asks first, with the
count, size and folder, like Copy all),
Reload, Preferences, theme toggle, GitHub, and the ☰ menu: Preferences (Ctrl+,), Check for Updates (not in
Flatpak), View on GitHub, Report an Issue, Getting Started, Keyboard Shortcuts (F1), About, Quit (Ctrl+Q).

**Sidebar:** search at the top (Ctrl+F), then LIBRARY (All Media, then its kinds: Photos, Videos, Favourites,
Live Photos, Portraits, Selfies, Slo-mo, Cinematic, Screenshots, each with its count for the whole library;
empty ones are left out), YEARS (year → month by capture date, then Undated), ALBUMS, COLLECTIONS (Hidden,
Recently Deleted, each only when enabled in Preferences). YEARS, ALBUMS and COLLECTIONS fold up from their
headings. The phone card at the bottom:
name, battery, model and iOS, storage bar; "Details" shows serial, UDID and the iCloud Backup hint.
- **Hidden album:** locked behind Face ID on the phone, so by default its items are left out everywhere and
  their cached thumbnails deleted. When shown, they get their own node (never in All Media or "Copy all"),
  with a 48 px blurred thumbnail and an 👁 to reveal one until quit; no full-size image is fetched while blurred.
- **Recently Deleted:** listed greyed out, never copied.

**Grid:**
- The kinds are places in the sidebar, like in Photos: choosing Videos shows every video, choosing a year
  or album shows all of it. Copied / Not copied are toggles above the grid and combine with any node. Sort by date (default, newest first), name, size or type;
  month headings (with "Select" per month) only in date order.
- Search matches name, place, albums, source app, camera, captions, keywords and the phone's labels, by word
  start.
- Square tiles, 80–300 px (a slider above the grid, Ctrl+=/−/0, Ctrl+scroll), virtualised: only visible rows are built and only their
  thumbnails requested, newest request first (`ROLLCOPY_DEV_REPEAT=N` multiplies a small library for testing).
  Tile marks: video duration, Live, and a green double tick when copied to the current destination (Edited
  shows as a tag in the list and the info pane, not on the tile).
- List view: name, date, size, file size, tags, copied mark; no thumbnails requested.
- Selection: click, Ctrl/Shift+click, Ctrl+A, Esc; arrows move focus (Shift extends), Space/Enter opens the
  viewer, double-click opens the system app.
- Thumbnails are cached per edit time, so an item edited on the phone gets a fresh one.

**Info pane** (resizable, hidden with × or `I`): preview, name, type and date, Copy / Open / Show in folder;
DETAILS (caption, type, taken with time zone, resolution, length, file size, marks), SOURCE (app, camera, lens,
exposure, albums, keywords), LOCATION (place, coordinates, Google Maps link; copy buttons), COPY (saves as,
e.g. "HEIC → JPG", whether and where it's copied). *Open* converts HEIC to JPG and videos to a temp file first.

**Viewer:** full window, ← / →, zoom and pan, details panel. Photos are drawn from a copy scaled with Lanczos
to the exact screen size (gpui's own scaling looks soft); the current photo and its two neighbours decode in
parallel; a label says what's still loading. Decoded images are released when the viewer closes.

**Status bar** (always last): what's on screen ("660 items · 600 photos · 60 videos · 12.4 GB") or the
selection with its conversions; short messages that fade after 4–15 s; free space on the destination disk,
named ("on C:", a USB drive's name, or "on this computer"; amber when the selection won't fit), read off the UI thread at most every 20 s.

**Transfer dock** (above the status bar): collapsed, one line with status icon, headline ("Copying 3 of 40"),
progress with size and time left, the current file, and Pause/Resume, Export error report, Open folder,
show/hide. Expanded, a row per item (Queued → Reading → Converting → Verifying → Done / Failed / Skipped /
Overwritten) with finish time; failed rows show the reason and Retry / Retry all failed.

**Tray and notifications:**
- Icon by status (idle, connected, copying with progress tooltip, error in red, originals only in iCloud in
  amber); menu: Show Rollcopy, device name,
  Pause/Resume, Quit. Cinnamon needs xapp-sn-watcher (present on Mint); GNOME needs the AppIndicator extension.
- Closing the window **during a copy** minimises it (gpui can't hide windows on Linux) and notifies; when the
  copies finish it notifies and stays in the tray. With no tray host or the preference off, closing asks
  "Keep copying / Quit". Closing while idle quits.
- Notifications for finished, paused and resumed queues, only when Rollcopy isn't the active window;
  "Transfers finished" opens the folder when clicked. `ROLLCOPY_DEBUG_NOTIFY=1` sends a test one.
- **One instance per session:** `flock` on `rollcopy.lock` plus the D-Bus name; a second launch activates
  the first window and exits.

## 7. Copy pipeline

1. **Source:** the edited render (`FullSizeRender.*`) if there is one, else the original.
2. **Convert** (`rollcopy-convert`):
   - HEIC → JPG, quality 92 by default: pixels rotated by heifer, EXIF orientation reset to 1, Display P3
     ICC profile, make/model, capture time with offset and GPS kept.
   - MOV → MP4, **lossless remux** by default (`-c copy -tag:v hvc1 -movflags +faststart -f mp4`): video and
     MP4-compatible audio only (AAC, ALAC, MP3, AC-3, E-AC-3, Opus, FLAC; drops iPhone 16+'s APAC track and
     Apple data tracks), keeps HLG HDR, drops the Dolby Vision box, keeps creation time, GPS and make.
   - Optional **H.264** (for old devices): tone-mapped to SDR. GPU path (CPU decode → `libplacebo` Hable →
     `h264_vaapi` QP 24) when a one-time trial encode on `/dev/dri/renderD*` works; else software zscale +
     `tonemap=hable` + libx264. `ROLLCOPY_NO_GPU` forces software. First usable audio track only.
   - JPG / PNG / GIF / MP4: copied byte for byte.
   - Live Photos: the still; with *Also copy the motion* on, the clip too, as `IMG_xxxx.MP4` in `videos/`.
3. **Destination:** `<dest>/<YYYY>/<MM>/images|videos/<name>.<ext>` by capture date in its own time zone, or
   flat (preference).
4. **Write safely:** write `.rollcopy-<pid>-<n>-<name>.part` beside the target, verify it (size, or a decode
   for converted files), rename no-clobber (`renameat2` NOREPLACE, or link + unlink; plain rename on shares
   that support neither when nothing is there), fsync the folder, set mtime to the capture time.
5. **Same name, different photo:** iOS reuses `IMG_0001`–`IMG_9999` across `DCIM/1xxAPPLE`. A file is an
   item's copy only when its mtime equals the capture time (2 s and quarter-hour slack for FAT); anything else
   is left alone and the item goes to `IMG_0057 (2).JPG`, `(3)`… (at most 10,000; any error other than "not
   there" fails the item at once). Queued items reserve their path; it's re-checked when the job starts.
   Undated items can't be told apart: any file at their path counts as theirs.
   An empty file with the item's time is not a copy (an older build saved iCloud placeholders that way): it
   is replaced without asking.
6. **Already copied:** ask *Skip / Overwrite* with "do this for the remaining n" (the queue holds only that
   item meanwhile), or always skip / always overwrite (preference). There is no "copied" database: badges and
   conflicts come from the destination folder itself.
7. **Originals only in iCloud:** with *Optimize iPhone Storage*, DCIM keeps 0-byte placeholders for photos
   whose original is in iCloud. A 0-byte source is never written: the item ends as *Only in iCloud* (not a
   failure, not retried automatically, not in the error history). The dock says how many and what to do
   (Settings → Photos → *Download and Keep Originals*, then Retry or Copy new); Retry works on those rows.
   Rollcopy does not download from iCloud (§2). Debug builds: `ROLLCOPY_DEV_ICLOUD=N` makes the next N copies act
   like that, to see it without such a phone.
8. **Limits:** ffprobe 60 s; ffmpeg max(120 s, 4× length) for remux, max(600 s, 20×) for H.264. Free space is
   checked before each item (item size, ×2 when converting, + 64 MB); too little pauses with "The destination
   disk is full". Items can be cancelled singly or all at once; cancelled is never a failure.
9. **Quitting:** stop the queue (running items end as Cancelled), kill conversions (wait ≤ 0.5 s), then delete
   this session's `.part` files. Leftovers from a crash are swept the next time that folder is written: a
   `.part` last written before this Rollcopy started and over 10 minutes ago.
10. **Concurrency:** Preferences → Conversion → *Copy at once*: Automatic (4 with 8+ CPU threads, else 2) or
   1–4. Measured 2026-12-23 on a 14-thread laptop, 480 MB of default conversions: 2 workers 18–19 s, 3 workers
   14.7 s, 4 workers 13.0 s (~37 MB/s, near the cable's ~39 MB/s). HEIC conversion is the bottleneck at 2.

## 8. Errors and history

- Each failure is saved with time, device, source path, stage (read / convert / write / verify), error and
  retry count, in `history.sqlite`. Real per-file failures are retried once automatically; disconnects pause
  instead (§5).
- *Export error report* saves a CSV. *Report an Issue* opens a GitHub form with app, Linux and phone model
  filled in (never the device name or serial). *Copy debug info* (About) adds desktop session, usbmuxd and iOS
  version.
- App log: `applog!` to stderr and `rollcopy.log`, never with device names, serials or file names.
- Crashes (`crash.rs`): a panic hook logs every panic as one line (thread, code location, message with home
  paths, absolute paths, media file names and device ids taken out). A panic on the main thread ends the app
  and leaves a `crashed` marker in the state folder; the next start shows "closed unexpectedly last time" with
  *Report an Issue* (the form's "What happened?" gets the panic line). If the phone thread or one of its main
  tasks (command router and server, copy queue) panics, a banner says so, with *Restart*; a panicking library
  load is a failed load. No crash-report window (gpui can't reliably draw one after the main thread panicked)
  and nothing is sent: reporting stays the user's choice. Debug builds: `ROLLCOPY_DEBUG_PANIC=main`, `thread`
  or `task` panics there 3 s after starting.

## 8a. Preferences

A separate window (☰ → Preferences, Ctrl+,); changes apply immediately.

| Section | Setting | Default |
|---|---|---|
| Destination | Base folder | `~/Pictures/Rollcopy/` |
| | Subfolder per device | On |
| | Layout | Year / Month / images·videos, or Flat |
| | When a file already exists | Ask / Always skip / Always overwrite |
| | Per-device folders chosen with 📁 (can be cleared) | — |
| Conversion | JPEG quality (presets 80–100) | 92 |
| | Videos | Lossless MP4 / H.264 (slower) |
| | Live Photos: also copy the motion | Off |
| Library | Show Hidden album | Off |
| | Show Recently Deleted | Off |
| App | Theme | System / Light / Dark |
| | Keep running in tray while copying | On |
| | Notify when transfers finish | On |
| | Check for updates on startup (≤ once a day) | Off |
| | Reset and restart (two-step): deletes `config.toml`, `ui.toml`, `history.sqlite`; never touches the phone, copies or thumbnails | — |

`config.toml` uses `serde(default)` so old files load; writes go to a temp file and are renamed; a broken file
becomes `config.toml.bad` and defaults load with a notice. `ui.toml` keeps window bounds, info-pane width, grid/list,
list columns, zoom, the dock's state and size, the last update-check time and whether the first-run guide was seen.

## 8b. About

A small dialog: icon, version with short git commit (`build.rs`), GitHub, Report an issue, Check for updates,
licence and credits (gpui, gpui-component, idevice, heifer, ksni or tray-icon, FFmpeg, Lucide icons), and
Copy debug info.

## 8c. Check for updates

Manual from ☰ or About, or on startup (preference). `GET https://api.github.com/repos/ankurk91/rollcopy-desktop-app/releases/latest`
(`User-Agent: Rollcopy/<version>`), 10 s timeout, compare `tag_name` with `semver`. Shows newer (with the
first ~20 lines of notes and a Download button to the release page) / up to date / no releases / couldn't
check. The startup check only speaks when there's an update. Never downloads anything. Hidden in Flatpak.

## 9. Icon

A purple film roll unrolling into a download arrow on a light rounded square
(`packaging/icons/io.github.ankurk91.rollcopy-desktop-app.svg`), used by the `.desktop` file, notifications
and About. The tray draws its own flat glyph (`tray.svg`) at runtime with `resvg`, recoloured for the system's light or
dark setting (the panel's, not Rollcopy's theme), plus a status dot.

## 10. Repo, packaging and release

```
crates/rollcopy-device    usbmuxd/lockdown/AFC, device info, pairing, read-only MediaFs
crates/rollcopy-library   Photos.sqlite + search-index reader, DCIM fallback, item model
crates/rollcopy-convert   HEIC→JPG, MOV→MP4, screen images
crates/rollcopy-queue     copy jobs, conflicts, retry, history
crates/rollcopy-app       gpui UI, tray, preferences (binary: rollcopy)
crates/rollcopy-cli       headless CLI (`info`, `ls`) for the crates above
packaging/icons           app and tray icons (SVG; rollcopy.ico for Windows)
packaging/linux           .desktop, metainfo, install-local.sh, AppImage/portable build scripts, CI packages
packaging/windows         Inno Setup installer script
```

- **CI** (pushes to main and PRs; every cargo command uses `--locked`): `ci-linux.yml` on `ubuntu-24.04` runs
  fmt, clippy `-D warnings`, tests (with ffmpeg), `.desktop` and AppStream validation; `ci-windows.yml`
  on `windows-2025` (no x64 Windows 11 runner exists) runs clippy and tests, with the latest ffmpeg from winget
  (`Gyan.FFmpeg`, as users install it) so the video tests run there too. winget is on that runner
  but undocumented, so winget steps have a timeout. Both can also be run by hand.
- **Release** (`release.yml`, tag `vX.Y.Z` equal to the Cargo.toml version): `build-linux` (`ubuntu-24.04`,
  for the glibc 2.39 baseline) makes the `.deb`, AppImage and portable tarball, `build-windows` the zip and
  installer (read-only token, no cache, artifacts kept 7 days); `publish` (`ubuntu-latest`, only when both
  builds succeeded) writes SHA256SUMS, attests provenance and creates one **draft**, published by hand. Run it
  by hand (no tag) to only build: that's how to get a Windows installer to try before a release. Targets
  Ubuntu 24.04+ (glibc 2.39), amd64. The `.deb` depends on usbmuxd and ffmpeg; the AppImage and tarball need
  them on the host.
- **Flatpak:** runs sandboxed with a usbmuxd relay (FLATPAK.md). Flathub declined it (needs host usbmuxd);
  FlatPark builds it from each published release's tarball.
- **Dependencies:** Actions on major-version tags; updated by hand and tested locally before releases.
  Dependabot opens security fixes only (no version updates). `rust-version` 1.100 (oldest tested; gpui needs newer than 1.98); builds use current stable.
- **Listings:** FlatPark, AlternativeTo.

## 11. Risks and open questions

Each risk has what already protects against it and the next concrete step.

**1. gpui is pre-1.0 and moves fast.** gpui-kit reached 1.0 (2026-12-14) and moved from the `gpui-pre`
snapshot to Zed's official `gpui` 0.3.0, which is still 0.x. We pin gpui-kit =1.0.0 (2026-12-16: 0.13.0 →
1.0.0 needed no code changes; binary −4.0 MB, no new system libraries; before that, 0.9.1 → 0.13.0 needed
async `open_window` and `WindowBounds::centered` with a display). Dependabot doesn't propose updates.
*Protection:* exact pin, UI kept thin, logic in headless crates with tests, gpui quirks listed in NOTES.md.
*Next:* stay close: before each release, check gpui-kit's release notes and upgrade one or two minor
versions (a branch with one commit per version). For each: fix the build, re-check every quirk in
NOTES.md "gpui / gpui-kit quirks", then smoke-test: X11 and the client-side title bar (`ROLLCOPY_CSD=1`),
5,000-item scroll (`ROLLCOPY_DEV_REPEAT`), viewer, Preferences window, dropdowns, tray.

**2. A new iOS breaks idevice (pairing, lockdown or AFC).** Proven on iOS 27, and idevice 0.1.68 is the latest
release. AFC and lockdown over usbmuxd are what Finder and libimobiledevice use, so Apple is unlikely to remove
them, but details (pairing, timeouts) have changed between versions before.
*Protection:* pinned version; every device call has a deadline; the guide stops after 3 failed pair requests
instead of looping; issue reports include the iOS version.
*Next:* each June (betas) or September (release), run `rollcopy-cli info` and `ls` against the new iOS before
users hit it, and watch idevice's releases for fixes. Keep a "Tested with iOS …" line in the README so users
on a newer version know to report.

**3. The Photos.sqlite schema changes.** *Protection:* columns are detected at runtime, join tables are found by
column names, optional parts become NULL when missing, and an unreadable database falls back to `DCIM/`
(the status bar says so). The search index is optional too. Since 2026-12-28, anything the reader expects and
doesn't find is logged by name once per load (table and column names only), so a renamed column shows up
in a user's log instead of as quietly missing captions; and the reader is tested against the real iOS 27.3
layout (`tests/fixtures/photos-ios27.sql`, Apple's CREATE TABLE statements only).
*Next:* with each new iOS, add its layout as a fixture (steps in NOTES.md) and run the tests.

**4. GNOME/Cinnamon auto-mounts the phone (gvfs).** Checked 2026-12-09: `gvfs-afc-volume-monitor` and
`gvfs-gphoto2-volume-monitor` run on the development laptop (Mint 22, gvfs 1.54), and Rollcopy has worked next
to them in every release. usbmuxd multiplexes AFC clients, and PTP uses a different USB interface.
(a) Tested 2026-12-28 (iPhone 15, iOS 27.3, Nemo): 9 back-to-back copies of one month at 4 at once while
the phone was open in the file manager, all complete, no failures or pauses, ~15 s each as without it. The
file manager itself couldn't list the phone (gphoto2 timeout, see NOTES), also with nothing copying.
(b) Tested the same day: with no pair record and the file manager open, plugging in showed Trust **once**;
Rollcopy paired in 9 s and loaded the library. gvfs only waited for the record. Nothing left to do here.

**5. heifer is young.** A decoding bug would mean wrong pictures or failed conversions, and it decodes HEICs
other people sent. *Protection:* pinned exactly; it matched libheif on real photos before replacing it
(NOTES.md, "Conversion"); before each release its releases are checked for fixes, and an upgrade is tried
on a month of real photos first.

**Not yet tested**

| What | How to test |
|---|---|
| A long copy while the phone auto-locks | Auto-Lock 30 s, copy ~2 GB without touching the phone. Worst case is a pause that resumes. If it never pauses, add no lock-screen tip. |
| A second device (another iPhone, an iPad) | Borrow one; check model names, the device switch, the per-device destination. |

No open questions for the user right now.

## 12. Backlog

Nothing queued; features and stability come first.

**Later, once there are more users:** a landing page (GitHub Pages) and a repo social-preview image.

**Later (v2+):** delete from the phone after copying (needs its own design and explicit confirmation; over PTP,
deletes skip Recently Deleted and edited items can't be deleted), upload to S3 / cloud
storage.
