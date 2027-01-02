# FAQ

Questions people ask about [Rollcopy](../README.md). For problems, see
[Troubleshooting](TROUBLESHOOTING.md).

**How do I transfer photos from an iPhone to Ubuntu, Linux Mint or Windows?**
Install Rollcopy, connect the iPhone with a USB cable, tap **Trust** on the phone, select the photos
and click **Copy selected**. No iCloud or Apple account is needed. On Linux nothing else is needed;
on Windows, install Apple's free **Apple Devices** app from the Microsoft Store first (Rollcopy
reaches the phone through it).

**Can it convert HEIC to JPG?**
Yes, while copying. HEIC photos become JPG (quality 92 by default, colour profile and EXIF kept) and
MOV videos become MP4. JPG, PNG and MP4 files are copied unchanged.

**Does it copy Live Photos and edited photos?**
Edited photos and videos are copied as edited. Live Photos are copied as the still photo; turn on
*Preferences → Conversion → Live Photos: also copy the motion* to get the moving part as a video too.

**Does it work on Fedora, Arch or other distributions?**
The `.deb` is for Ubuntu 24.04+ and its derivatives. The AppImage may run on other 64-bit distributions
with glibc 2.39 or newer, with `usbmuxd` and `ffmpeg` installed; this isn't tested yet.

**Does it work on Windows?**
Yes, on 64-bit Windows 11, or Windows 10 22H2 (Windows 10 isn't tested yet). Download the Windows installer from
[Releases](https://github.com/ankurk91/rollcopy-desktop-app/releases); see the
[README](../README.md#windows) for what to install. Videos become MP4 only if ffmpeg is installed
(`winget install -e --id Gyan.FFmpeg`); otherwise they're copied as MOV. No macOS version is planned.

**Can it delete photos from the iPhone or free up space?**
No. Rollcopy only reads from the phone; it never changes or deletes anything on it.
