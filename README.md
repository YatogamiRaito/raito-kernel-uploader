# Raito Kernel Uploader

Installs a **Raito ROM** (One UI 9 for Galaxy S20 FE, SM-G780G and SM-G781B) release zip over `adb sideload`.
It is a Rust port of the ROM's `install.ps1`: the same steps, the same checks and the same messages, plus extra
checks and step-by-step guidance. It never formats, wipes or erases anything.

Türkçe: [README.tr.md](README.tr.md)

## Use

Put the release zip and its `.sha256` next to each other, then either

- double-click `raito-kernel-uploader.exe`: a window opens. It selects the zip next to it, or you drop the zip onto the
  window (or onto the exe itself). Press **Check the zip and the phone**; you are asked once more before the phone
  restarts, or
- run it from a terminal, where it works as before without a window:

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
| `--ignore-dirty-flash-check` | Continue with a warning even when the dirty flash check says the data would be locked. |
| `gui` | Opens the window from a terminal, on Windows, Linux and macOS. Takes the same options; `--yes` has no effect there, because the window always asks. |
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
- Dirty flash check (see below) before anything is sent to the phone.
- Administrator rights are reported (not needed).
- The window cannot be closed by accident while the phone restarts or the zip is being sent.
- If the window cannot open (for example no OpenGL driver), the install continues in a console, which stays open at the
  end so the result can be read.

## Dirty flash check

Installing over the current system keeps the apps and data only when all of these hold:

| Condition | Why | How it is read |
|---|---|---|
| Same phone: SM-G780G or SM-G781B | The ROM is built for these two models only | `ro.boot.bootloader` (the ROM package also checks `ro.boot.em.model`) |
| The kernel's security level does not go down | Keymaster refuses a lower `os_version` / `os_patch_level` after it has seen a higher one, and the data cannot be unlocked (s20fe-kernel `build.sh`, `README.r8q.md`) | Recovery: the first 64 bytes of the `boot` partition. Zip: the header of `boot.img` |
| The installed ROM is Raito ROM or UN1CA built for the S20 FE (r8q) | Same vendor, fstab and encryption; from stock or any other ROM a factory reset is needed (s20fe-oneui9 README) | Android: `ro.unica.version`, `ro.unica.device`, Raito props and files; recovery: `/cache/recovery/last_raito-repair.txt` |
| Android does not go back to an older version | Data of a newer Android cannot be used by an older one | `ro.build.version.release` against `post-sdk-level` in the zip's OTA metadata |

Results:

- **OK**: the phone runs Raito ROM and the kernel level does not go down, or the data partition is empty (formatted).
- **Not possible**: stock One UI, another ROM, a newer Android version or a lower kernel level. The app stops before
  anything is sent and explains why. `--ignore-dirty-flash-check` turns this into a warning.
- **Not confirmed**: a UN1CA build that meets the conditions (installing over it has not been tested), or the phone
  started in recovery or sideload mode so the installed ROM could not be read. The app recommends Format Data and
  asks before continuing.

Signature changes do not block a dirty flash. Android keeps the data of a system app whose signature changed
(`ReconcilePackageUtils`: "System package … signature changed; retaining data."), so a ROM signed with another key
needs no check.

Root is shown, not judged. In recovery the app lists `/data/adb/magisk`, `/data/adb/ksu` and `/data/adb/ap`, and each
module in `/data/adb/modules` with its `disable`, `remove` and `zygisk` markers. Magisk and APatch stop running because
the Raito kernel replaces them; modules that are turned on are named, with the Volume Down rescue from the Raito
README. Whether a module stops the phone from booting cannot be known before the install.

The app only reads (`getprop`, file checks, the boot header); it never formats or wipes anything, and it does not
turn modules off.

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

The tests include end-to-end runs against a fake adb (`examples/fake_adb.rs`) that check the same adb commands are
issued in the same order as `install.ps1`.

The window (`src/gui.rs`, egui) and the console are two front ends of the same installer: `src/installer.rs` talks to
the user only through the `Frontend` trait in `src/ui.rs`. To try the window without a phone, build the fake adb with
`cargo build --example fake_adb`, point `FAKE_ADB_DIR` at a folder with its state files, and run
`raito-kernel-uploader gui --adb target/debug/examples/fake_adb`.

## Roadmap

- **ROM download** (`download-rom`): find the latest release on GitHub, download the zip and its `.sha256` with
  resume and free-space checks, verify, then hand it to the installer. The `RomSource` trait in `src/rom.rs` is in
  place; a mirror or the `s20fe-updates` feed can be added behind it.
- macOS USB diagnosis (IOKit) and signed/notarised builds.
- Linux: ship the udev rule and offer to install it.
- Signed Windows exe and a release workflow that attaches it to GitHub Releases.
- Translations (Turkish first).
