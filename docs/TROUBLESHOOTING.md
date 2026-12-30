# Troubleshooting

Common problems with [Rollcopy](../README.md) and how to fix them. Rollcopy only ever reads from
the phone, so none of these can harm what's on it.

- **"Open folder" / "Show in folder" does nothing or takes ages (Linux Mint):** a stuck Nemo
  window process makes every new folder wait for it. Run `nemo -q`, then try again.
- **Photos open in an error in the image viewer:** Rollcopy's *Open* turns HEIC into JPG first, so
  any viewer can show it; copies you make are JPG already.
- **"The connection keeps dropping" / phone not detected:** try another cable or USB port, without
  a hub. Many cheap cables only charge.
- **"Unlock your iPhone and tap Trust" doesn't go away:** unplug, unlock the phone, plug in again and
  tap **Trust**. If you tapped **Don't Trust**, unplugging and plugging in asks again.
- **Saving to a network share:** shares opened in Files (`smb://…`, under `/run/user/…/gvfs/`), sshfs
  and some USB-drive FUSE drivers work. Rollcopy still never replaces a file that's already there.
- **Videos don't play (fresh Ubuntu):** Ubuntu's video player can't decode iPhone (HEVC) or app
  (H.264) videos until its codecs are installed: `sudo apt install gstreamer1.0-libav`, or install
  VLC. Rollcopy says so when you *Open* a video and the codecs are missing. The copied files are fine.
- **Videos play in black and white:** iPhone videos are HDR (HLG / Dolby Vision). Some Linux players,
  such as Celluloid/mpv on some setups, show these in black and white. The file is fine; VLC,
  Android and iPhone play it in colour. To get standard-colour H.264 files, choose
  *Preferences → Conversion → Videos → H.264 (slower)*.
- **Something failed:** the transfer list at the bottom shows the reason. *Export error report*
  saves a CSV, and `rollcopy.log` has the app's log: `~/.local/state/rollcopy/` on Linux,
  `%LOCALAPPDATA%\ankurk91\rollcopy\data\` on Windows.

### Windows

- **"Install or open Apple Devices" / phone not detected:** Rollcopy needs Apple's Apple Devices
  app (Microsoft Store, or `winget install -e --id 9NP83LWLPZ9K --source msstore`) or iTunes. If it's
  installed, open it from the Start menu (that starts Apple's phone service), then unplug and plug in
  the phone. Restarting the PC also helps after installing it.
- **Videos are copied as MOV, not MP4:** ffmpeg isn't installed. Run
  `winget install -e --id Gyan.FFmpeg`, then restart Rollcopy.
- **Videos don't play, or play without a picture:** iPhone videos are HEVC, which Windows plays only
  with *HEVC Video Extensions* from the Microsoft Store. Install that, or VLC
  (`winget install -e --id VideoLAN.VLC`). Rollcopy says so when you *Open* a video and neither is
  there. For files that play anywhere, choose *Preferences → Conversion → Videos → H.264 (slower)*.
  The copied files are fine.
- **"Copies go to a folder in OneDrive":** with OneDrive folder backup on, Pictures is inside OneDrive,
  so every copy is uploaded too and uses OneDrive storage. Click **Choose another folder**, or close the
  notice to keep it.
- **"Windows protected your PC" when starting it:** Rollcopy isn't code-signed. Click **More info**,
  then **Run anyway**.
- **Notifications come from "Windows PowerShell":** expected with the zip; the installer gives them
  Rollcopy's name and icon. They work either way, and clicking one opens Rollcopy.

## Still stuck?

Please report problems with *☰ → Report an Issue*: it opens a GitHub issue form with the version,
system details and phone model filled in (never the phone's name or serial). Or use
[Issues](https://github.com/ankurk91/rollcopy-desktop-app/issues) directly.

See also the [FAQ](FAQ.md).
