# Windows plug-ins on Linux (Wine)

On Linux, AudiForm 2 runs Windows VST3, VST 2 and CLAP plug-ins through
[Wine](https://www.winehq.org/), including the ones installed on a
dual-boot machine's Windows drive.

## How it works

Plug-ins never run inside the app. Each runs in a separate host process
that talks to the app only through its stdin and stdout pipes. That is the
same on every system. On Linux that host is the Windows build of the
plug-in host, `af2-plughost.exe`, run with Wine. Wine loads the Windows
plug-in, the host runs it, and the app sends it audio the same way it does
on Windows. Only two things change at the boundary
(`crates/af2-vst3/src/wine.rs`):

- Paths are handed to the host as Wine sees them: `/run/media/me/Windows/x.vst3`
  becomes `Z:\run\media\me\Windows\x.vst3`.
- The host is not given the app's process id (a Linux id means nothing to
  Windows calls). It ends when its pipe from the app closes.

A plug-in that crashes, or crashes Wine, takes down only its own host.

## Setting it up

(The Flatpak has Wine and the host built in: skip to step 3.)

1. Install Wine from your distribution (`sudo dnf install wine` on Fedora,
   `sudo apt install wine` on Debian/Ubuntu). Only 64-bit plug-ins are
   used, so 32-bit Wine is not needed.
2. Put `af2-plughost.exe` beside `audiform2`. The AppImage and the Linux release
   tarball already have it. From source:

   ```bash
   scripts/build-wine-host.sh
   ```

   It must come from the same version as the app. A host from another
   version is refused with a "protocol" message.
3. Open the Audio Plug-In Manager and scan. These folders are added
   automatically when they exist:
   - in the Wine prefix (`$WINEPREFIX`, else `~/.wine`) and on every mounted
     NTFS drive that has a `Program Files` folder:
     `Program Files/Common Files/VST3`, `Program Files/Common Files/CLAP`,
     the usual VST 2 folders (`Program Files/VSTPlugins`,
     `Program Files/Steinberg/VSTPlugins`, `Common Files/VST2`, ...) and
     each user's `AppData/Local/Programs/Common/VST3` and `CLAP`.
   - Any other folder can be added under **Folders**, as on Windows.

The first time Wine runs it sets up its prefix, which can take up to a
minute.

## Settings

| Variable | Meaning |
| --- | --- |
| `AF2_WINE` | The Wine program (default: `wine`, then `wine64`, on `PATH`) |
| `AF2_WINE_PLUGIN_HOST` | The Windows host (default: `af2-plughost.exe` beside the app, in `../lib/audiform2/`, or in `~/.local/share/Audiform2/`) |
| `WINEPREFIX` | Wine's prefix, as for any Wine program |
| `WINEDEBUG` | Wine's log (hosts run with `-all` unless this is set) |
| `AF2_PLUGHOST_STDERR` | Show what hosts print, for finding why a plug-in fails |

## What to expect

- **Audio processing** runs at full speed. Wine is not an emulator, so a
  plug-in's DSP costs what it does on Windows. Audio goes to the host
  through the same pipe and buffering (twice the device buffer) as on
  Windows.
- **Small buffers.** Wine schedules real-time threads less well than
  Windows, so below about 128 samples dropouts are more likely. A Wine and
  kernel with ntsync help.
- **Plug-in windows** open as their own windows (not owned by the app's
  window). Ones drawn with Direct2D or OpenGL may redraw slowly.
- **Copy protection.** Plug-ins behind iLok/PACE and some other schemes
  usually do not run under Wine. They show up under **Problems**.
- **Mounted Windows drives.** Mount the drive read-write if a plug-in
  writes next to itself (settings, licences). A drive that Windows left
  hibernated (Fast Startup) mounts read-only.
- **The Flatpak** brings its own Wine (Flathub's Wine base app) and the
  host, so nothing needs installing. Its Wine prefix is its own,
  `~/.var/app/io.github.audiformer.AudiForm2/data/wine`. Plug-ins installed
  in `~/.wine` are still found and run from there.
