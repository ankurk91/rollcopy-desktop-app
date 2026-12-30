# Flatpak

How Rollcopy runs inside Flatpak, how it's distributed (on
[FlatPark](https://flatpark.org)), what was tested, and how releases reach it.

**History.** A Flathub submission (flathub/flathub#11388, 2026-11) was turned
down under Flathub's "host-dependent applications" rule, because Rollcopy needs
the host's usbmuxd service. FlatPark lists apps from the developer's own
release files, and allows AI-assisted apps and packaging.

## The phone: a relay for usbmuxd

Rollcopy talks to the iPhone through the host's usbmuxd socket,
`/run/usbmuxd`. Tested on Linux Mint 22 with Flatpak 1.14.6 (2026-11-26):

| Situation | Plain `--filesystem=/run/usbmuxd` |
|---|---|
| Phone plugged in before the app starts | Works |
| App started first, phone plugged in later | Never sees the phone |
| Phone unplugged and plugged in again | "Connection refused" until restart |
| `--filesystem=/run` instead | Not allowed by Flatpak |

usbmuxd makes a new socket each time a phone is plugged in, and a sandbox
only sees the one that existed when it started. So inside Flatpak (detected
by `/.flatpak-info`) Rollcopy:

1. points all phone access at a relay socket in its runtime folder,
   `$XDG_RUNTIME_DIR/app/$FLATPAK_ID/usbmuxd`, which every sandbox of the
   app shares;
2. while that relay doesn't answer **and an Apple device is on the USB
   bus**, asks the Flatpak portal for a fresh sandbox (`flatpak-spawn`,
   never `--host`) running `rollcopy --usbmuxd-relay`. A fresh sandbox sees
   the current usbmuxd socket. The relay passes bytes through and adds no
   way to change the phone;
3. the relay ends when its usbmuxd socket goes stale (re-plug) or when the
   app is gone (it watches a lock the app holds), and the app starts a new
   one within 3 seconds.

With no phone plugged in, usbmuxd has no socket and a helper would exit at
once, so the app doesn't start any: it reads `/sys/bus/usb/devices` for
Apple's vendor ID (05ac) every 3 seconds instead. Flatpak shows that folder
read-only in every sandbox, even without device access (checked
2026-12-06 with `--nodevice=all`). Until 0.9.0 the app started a sandbox
every 3 seconds whenever no phone was plugged in (review N3). If helpers keep
failing with a phone plugged in (usbmuxd not installed on the host), the
wait between them grows from 3 to 30 seconds; focusing the window tries again
at once.

Tested by hand: plugged in after start, unplugged and re-plugged while
running, the phone came back within a second each time, with no restart.
Code: `crates/rollcopy-device/src/{mux,relay}.rs`, `crates/rollcopy-app/src/flatpak.rs`.

usbmuxd itself must be installed on the host (the description says so); the
sandbox can't check, so the "plug in" screen mentions it.

## Other sandbox changes in the app

- **D-Bus:** the app uses zbus 5. zbus 6 pipelines its connection handshake,
  which `xdg-dbus-proxy` before 0.1.6 can't parse ("Invalid message header
  read"); Ubuntu 24.04 and Mint 22 ship 0.1.5. With zbus 6, notifications
  and the single-instance name failed inside Flatpak.
- **Tray:** registers without its own `StatusNotifierItem-<pid>-<n>` D-Bus
  name inside Flatpak (ksni `disable_dbus_name`); the sandbox may not own it.
- **Open:** `xdg-open` inside the runtime goes through the OpenURI portal,
  which asks which app to use. The player check (`xdg-mime`, GStreamer
  plugins) is skipped; the sandbox can't see the host's apps.
- **Notifications:** sent through the notification portal
  (`org.freedesktop.portal.Notification`), so no `--talk-name` for the
  notification service is needed (Flathub's reviewers asked for this). Clicks
  come back as the portal's `ActionInvoked`. Outside Flatpak they still go to
  `org.freedesktop.Notifications` directly.
- **Show in folder:** the OpenURI portal's `OpenDirectory`, with the file as
  an fd, instead of `FileManager1` over `dbus-send`.
- **Updates:** "Check for updates" is hidden; FlatPark updates the app, and
  the check pointed at GitHub's .deb and AppImage. So the app needs no
  network access.
- **ffmpeg:** Rollcopy runs the `ffmpeg`/`ffprobe` next to its own binary when
  there is one (the portable tarball has them), otherwise the ones on `PATH`.
- Folder picker: gpui uses the FileChooser portal already.

## How it's distributed

**The portable tarball.** Each GitHub release has
`rollcopy-<version>-x86_64.tar.gz` (built by `packaging/linux/build-portable.sh` in
the release workflow): one folder, `rollcopy/`, with `usr/bin/{rollcopy,ffmpeg,
ffprobe}` and the libraries they need in `usr/lib` (linuxdeploy copies them and
sets `$ORIGIN`-relative RPATHs; base system libraries such as glibc, GL and X11
come from the system or the Flatpak runtime). It's Ubuntu 24.04's ffmpeg with
all its libraries, about 117 MB; a leaner self-built ffmpeg could shrink it
later.

**Listed on FlatPark** since 2026-11-30 ([app page](https://flatpark.org/apps/io.github.ankurk91.rollcopy-desktop-app/),
[flatpark/flatpark#1665](https://github.com/flatpark/flatpark/pull/1665)), developer-approved.

**The FlatPark package** lives in
[`flatpark/flatpark`](https://github.com/flatpark/flatpark), folder
`registry/io.github.ankurk91.rollcopy-desktop-app/`: the descriptor
(`flatpark.yml`), a manifest that pins the tarball as extra-data (URL, sha256,
size), `apply_extra.sh` (unpacks it to `/app/extra/rollcopy` at install time),
a launcher, our desktop file, metainfo (one release entry) and icon, and
`resolve-update.sh`, which finds the newest GitHub release's tarball.

**Permissions** (`finish-args`), and why:

| Permission | Why |
|---|---|
| `--share=ipc`, `--socket=wayland`, `--socket=fallback-x11`, `--device=dri` | The window; gpui renders with Vulkan |
| `--talk-name=org.a11y.Bus` | Accessibility (screen readers), through AccessKit |
| `--filesystem=/run/usbmuxd` | The phone, through the relay (above) |
| `--filesystem=xdg-pictures` | The default destination, `~/Pictures/Rollcopy`; other folders come through the folder picker portal |
| `--talk-name=org.kde.StatusNotifierWatcher` | The tray icon while copying |

Not needed: `--share=network`, notifications (portal), `--device=all`,
`--talk-name=org.freedesktop.Flatpak` (the relay uses the normal portal).

## Releases

Nothing to do by hand. When a release is published, `.github/workflows/flatpark.yml`
(FlatPark's publish-action) tells FlatPark at once; otherwise its `update-check`
runs every package's `resolve-update.sh` twice a day. For a new release it re-pins the tarball
(sha256 and size from GitHub's release API), adds a `<release>` to the
package's metainfo, checks the tarball still unpacks, and publishes. The
release must be **published** (not a draft) and carry
`rollcopy-<version>-x86_64.tar.gz` with the same layout.

A change in the tarball's layout (a renamed binary, a new folder) needs the
package's `apply_extra.sh` changed in a FlatPark PR first. Changes to
permissions or the description are FlatPark PRs too.

## Testing the package locally

In a clone of `flatpark/flatpark` (needs node, and `ostree` for
`publish.sh --verify`):

```sh
node scripts/audit-descriptor.mjs registry/io.github.ankurk91.rollcopy-desktop-app/flatpark.yml
./scripts/check-apply-extra.sh io.github.ankurk91.rollcopy-desktop-app
FLATPARK_VERIFY_KEEP=1 ./scripts/publish.sh --verify io.github.ankurk91.rollcopy-desktop-app
```

Without `ostree`, after the build step install from the built repo directly:

```sh
flatpak --user remote-add --if-not-exists --no-gpg-verify flatpark-local out/repo
flatpak --user install flatpark-local io.github.ankurk91.rollcopy-desktop-app
```

To test an unreleased tarball, serve `dist/` (`python3 -m http.server 8765`)
and pin `http://127.0.0.1:8765/rollcopy-<version>-x86_64.tar.gz` with its
sha256 and size; never commit that pin.

Then check:

```sh
flatpak run io.github.ankurk91.rollcopy-desktop-app
flatpak run --command=sh io.github.ankurk91.rollcopy-desktop-app
flatpak run --log-session-bus io.github.ankurk91.rollcopy-desktop-app
flatpak info --show-permissions io.github.ankurk91.rollcopy-desktop-app
flatpak kill io.github.ankurk91.rollcopy-desktop-app
```

With a phone: plugged in after start, re-plugged while running, a photo and
a video copied, Open, Show in folder, a notification, the tray. Remove the
test install and its remote afterwards:

```sh
flatpak uninstall --user io.github.ankurk91.rollcopy-desktop-app
flatpak --user remote-delete --force flatpark-local
```
