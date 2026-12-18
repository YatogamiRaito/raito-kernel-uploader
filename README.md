# Raito Kernel Uploader

Installs a **Raito ROM** (One UI 9 for Galaxy S20 FE, SM-G780G and SM-G781B) release zip over `adb sideload`.
It is a Rust port of the ROM's `install.ps1`: the same steps, the same checks and the same messages, plus extra
checks and step-by-step guidance. It never formats, wipes or erases anything.

Türkçe: [README.tr.md](README.tr.md)

## Use

Put the release zip and its `.sha256` next to each other, then either

- double-click `raito-kernel-uploader.exe` and follow the prompts (it finds the zip next to it, or asks you to drag it
  onto the window), or
- run it from a terminal:

```powershell
raito-kernel-uploader.exe S20FE-OneUI9-2026.12.18.zip
```

`-Zip <file>` works as in `install.ps1`. Options:

| Option | What it does |
|---|---|
| `ZIP` / `--zip ZIP` | The release zip. Its `.sha256` must be next to it. |
| `-y`, `--yes` | Do not ask for confirmations. The model question in sideload mode is still asked. |
| `--adb PATH` | Use this adb instead of the one in PATH or the downloaded platform-tools. |
| `--no-pause` | Do not wait for Enter before the window closes (double-click start on Windows). |
| `--no-color` | Plain output. `NO_COLOR` is also honoured. |
| `download-rom` | Reserved for downloading releases (not available yet, see the roadmap). |

Every run writes a log to `logs/` next to the app (or to the user data folder when that is not writable). Attach it
to a GitHub issue when something goes wrong.

## What it does (same as install.ps1)

1. Finds adb in PATH, then in `platform-tools` next to the app; otherwise downloads Google's official platform-tools
   and unpacks it there.
2. Shows the update warning (no Odin, no stock firmware, no Format Data, no wipe).
3. Verifies the zip against `<zip>.sha256`.
4. Reads the phone state. In Android or recovery it reads `ro.boot.bootloader` and accepts only G780G\* and G781B\*.
   In sideload mode it asks you to type the model (never "yes", because OrangeFox's Format Data also asks for "yes").
5. Reboots to recovery when needed (waits up to 3 minutes), detects Skyward or OrangeFox/TWRP, starts sideload with
   `twrp sideload`, and waits for sideload mode (1 minute, then 3 more minutes with USB diagnosis every 30 seconds).
6. Sends the zip with `adb sideload`. A non-zero exit code, or a transfer of a zip over 1 GB that ends in under 30
   seconds, stops with an error and never says "Done". On OrangeFox it leaves the sideload screen afterwards.

## Extra checks

- The zip exists, is a file, is not empty and really is a zip; the `.sha256` holds a valid SHA-256 value and a
  warning is shown when it names another file.
- Checksum progress with speed; platform-tools download progress; a download that ends early is rejected.
- Free disk space before downloading platform-tools; a non-writable app folder falls back to the user data folder.
- adb is started once (`adb version`) before use, so a broken or blocked adb is reported as such.
- `adb devices`: more than one device, "unauthorized" (waits 60 s for the USB debugging prompt), "offline" (restarts
  the adb server), "no permissions" (Linux udev hint).
- "No phone found" shows the USB diagnosis and lets you reconnect and retry instead of exiting at once.
- Battery level (Android and recovery); below 30 % it warns and asks before continuing.
- A summary and a single confirmation before the phone is touched.
- Administrator rights are reported (not needed).
- On Windows a double-clicked window stays open at the end so the result can be read.

## Platforms

| | Status |
|---|---|
| Windows 10/11 x64 | Full support. USB diagnosis with SetupAPI and CfgMgr32 (windows-rs), as `Get-PnpDevice` did. |
| Linux | Install flow works. USB diagnosis from `/sys/bus/usb/devices`, with a udev hint for permission problems. |
| macOS | Install flow works. No USB diagnosis yet. |

All OS-specific code is behind the `Platform` trait in `src/platform/`.

## Build

```sh
cargo build --release                                   # this machine
cargo build --release --target x86_64-pc-windows-gnu   # Windows exe from Linux (needs mingw-w64)
cargo test
```

The tests include end-to-end runs against a fake adb (Unix only) that check the same adb commands are issued in the
same order as `install.ps1`.

## Roadmap

- **ROM download** (`download-rom`): find the latest release on GitHub, download the zip and its `.sha256` with
  resume and free-space checks, verify, then hand it to the installer. The `RomSource` trait in `src/rom.rs` is in
  place; a mirror or the `s20fe-updates` feed can be added behind it.
- macOS USB diagnosis (IOKit) and signed/notarised builds.
- Linux: ship the udev rule and offer to install it.
- Signed Windows exe and a release workflow that attaches it to GitHub Releases.
- Translations (Turkish first) and an optional GUI on top of the same installer core.
