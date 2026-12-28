# Raito Kernel Uploader

Installs a **Raito ROM** (One UI 9 for Galaxy S20 FE, SM-G780G, SM-G781B, SM-G7810 and SM-G781N) release zip over `adb sideload`.
It is the ROM's installer, with checks before every step and step-by-step guidance. It never formats, wipes or erases anything.

The SM-G7810 and SM-G781N need ROM 2026.12.23 or newer.

This app is for the first install and for whole zips. From Raito ROM 1.0.0 on, the phone's own **Raito Kernel** app installs the
small updates that follow.

Telegram group of the project: [t.me/raitoproject](https://t.me/raitoproject)

Türkçe: [README.tr.md](README.tr.md)

## Download

Windows: `raito-kernel-uploader.exe` from [Releases](https://github.com/YatogamiRaito/raito-kernel-uploader/releases),
with its `.sha256`. It is a single file; nothing has to be installed. The exe is not signed yet, so Windows may say
"Windows protected your PC": choose **More info**, then **Run anyway**. On Linux and macOS, build it with
`cargo build --release`.

## Use

Put the release zip and its `.sha256` next to each other, then either

- double-click `raito-kernel-uploader.exe`: a window opens. It selects the zip next to it, or you drop the zip onto the
  window (or onto the exe itself). Press **Check the zip and the phone**; you are asked once more before the phone
  restarts, or
- run it from a terminal, where it works as before without a window:

```powershell
raito-kernel-uploader.exe S20FE-OneUI9-1.0.0.zip
```

`-Zip <file>` works too. Options:

| Option | What it does |
|---|---|
| `ZIP` / `--zip ZIP` | The release zip. Its `.sha256` must be next to it. |
| `-y`, `--yes` | Do not ask for confirmations. The model and the installed ROM are still asked when they cannot be read. |
| `--adb PATH` | Use this adb instead of the one in PATH or the downloaded platform-tools. |
| `--no-pause` | Do not wait for Enter before the window closes (double-click start on Windows). |
| `--no-color` | Plain output. `NO_COLOR` is also honoured. |
| `--lang LANG` | Language of the app: `en`, `cs`, `de`, `es`, `fr`, `hi`, `id`, `it`, `nl`, `pl`, `pt`, `ro`, `ru`, `th`, `tr`, `uk` or `vi`. By default it follows the system. After a command, for example `status --lang en`. |
| `--no-update-check` | Do not ask GitHub whether a newer version of this app exists. |
| `guide --model MODEL` | The first install on a phone that comes from stock and has no custom recovery yet, step by step for that model. `--download FOLDER` also downloads the model's recovery and vbmeta files from the Skyward release and checks their SHA-256. You run Odin yourself. The window has the same as **First install guide**. |
| `gui` | Opens the window from a terminal, on Windows, Linux and macOS. Takes the same options; `--yes` has no effect there, because the window always asks. |
| `status` | Reads the connected phone and prints what it is, what is installed and a health check. In Android: old firmware, a modem that does not run or does not fit, data left from another system (installed without Format Data), a kernel that is not Raito ROM's, a restart caused by a kernel crash or freeze, Android's core restarting or freezing (watchdog), apps and the screen not responding, crashes since the start, storage, memory and battery. In the recovery (Skyward, OrangeFox/TWRP): the data's encryption key, an install or a restore that was cut off, a failed last install, a crash or freeze before the restart (from the previous start's kernel log), old firmware and a low battery. It only reads; the window shows the same on its first page while it waits for the phone. |
| `log` | Saves a log of the connected phone for the developer: `raito-log-<date>.zip` in the `logs/` folder. It holds the health check, logcat (with crashes and ANRs), memory, CPU, temperature, graphics and storage state, the app list and the last install logs of this app; in the recovery, its log, the last install log, the kernel log, the previous start's kernel log and, in Skyward, its own report and the kernel logs of its last three starts. In Android it also lists Android's crash and freeze records (dropbox) and the restart reasons. Serial numbers, IMEI, SIM numbers, e-mail addresses, phone numbers, MAC and IP addresses and Wi-Fi names are removed first; `README.txt` in the zip says what was removed. Nothing is sent anywhere and nothing on the phone changes. `--root` (in the window, **Include the root modules in the log**) also reads the list of root modules with their versions and state and the kernel log; it asks the phone for root and is off by default. `--full` also saves Android's complete `adb bugreport` (2-3 minutes; personal data is not removed from it). The window has the same as **Save a log** and **Full bug report** under the phone. |
| `download-rom` | Reserved for downloading releases (not available yet, see the roadmap). |

Right-click any text in the window to copy it, the selected text or the whole page.

The app follows the language of the system. The translations are in `lang/`; a text without one is shown in English. The
log file is always in English, so the developer can read it. Arabic is missing because the window cannot draw
right-to-left text, and the Windows console shows English instead of Hindi and Thai, which it cannot draw.

When it starts, the window asks GitHub whether a newer version of this app exists and shows a line with the download page;
in a terminal the line comes at the end. Nothing is downloaded or replaced by itself.

Every run writes a log to `logs/` next to the app (or to the user data folder when that is not writable). Attach it
to a GitHub issue when something goes wrong.

## What it does

1. Finds adb in PATH, then in `platform-tools` next to the app; otherwise downloads Google's official platform-tools
   and unpacks it there.
2. Verifies the zip against `<zip>.sha256`.
3. Reads the phone state. In Android or recovery it reads `ro.boot.bootloader` and accepts only G780G\*, G781B\*, G7810\* and G781N\*.
   In sideload mode it asks you to type the model (never "yes", because OrangeFox's Format Data also asks for "yes").
4. Reboots to recovery when needed (waits up to 3 minutes), detects Skyward or OrangeFox/TWRP, starts sideload with
   `twrp sideload`, and waits for sideload mode (1 minute, then 3 more minutes with USB diagnosis every 30 seconds).
5. Sends the zip with `adb sideload`. A non-zero exit code, or a transfer of a zip over 1 GB that ends in under 30
   seconds, stops with an error and never says "Done". On OrangeFox it leaves the sideload screen afterwards.
6. Reads the result from the recovery's own record. It says "installed" only when the recovery recorded a success. A
   failure is shown with its reason, and with whether the system on the phone is still unchanged. When the record cannot be
   read it says so and asks you to look at the phone.
7. After an update, restarts the phone into Android when you agree and waits up to 15 minutes until Android reports
   that it has started. After Format Data USB debugging is off, so a clean install cannot be followed.

## Extra checks

- The zip exists, is a file, is not empty and really is a zip; the `.sha256` holds a valid SHA-256 value and a
  warning is shown when it names another file.
- The models the zip accepts are read from the zip. A phone it would refuse with error E3004 is told so before it restarts,
  not after the transfer.
- Checksum progress with speed; platform-tools download progress; a download that ends early is rejected.
- Free disk space before downloading platform-tools; a non-writable app folder falls back to the user data folder.
- adb is started once (`adb version`) before use, so a broken or blocked adb is reported as such.
- `adb devices`: more than one device, "unauthorized" (waits 60 s for the USB debugging prompt), "offline" (restarts
  the adb server), "no permissions" (Linux udev hint).
- "No phone found" shows the USB diagnosis and lets you reconnect and retry instead of exiting at once.
- Battery level (Android and recovery); below 30 % it warns and asks before continuing.
- A summary and a single confirmation before the phone is touched.
- What the install needs first, stock firmware or Format Data (see below), before anything is sent to the phone. The
  "no Format Data" text is shown only when Raito ROM is being updated.
- Administrator rights are reported (not needed).
- The window cannot be closed by accident while the phone restarts or the zip is being sent.
- If the window cannot open (for example no OpenGL driver), the install continues in a console, which stays open at the
  end so the result can be read.

## What is needed before the install

| The phone has | Stock firmware / Odin | Format Data |
|---|---|---|
| Raito ROM (any release) | not needed | **not needed**, apps and data are kept |
| UN1CA or another ROM | not needed | **needed first** |
| Stock One UI | not reinstalled; Odin only for the recovery and vbmeta | **needed first** |
| Firmware that is too old, whatever the ROM | **latest official firmware first** | needed first |

**Stock firmware.** The release zip does not contain the modem and bootloader, so it needs a phone with Android 13
firmware: bootloader `G780GXXU3DVK5` or newer on the SM-G780G (4G), `G781BXXU4GVK6` or newer on the SM-G781B (5G), `G7810ZCU3GVK7` / `G7810ZHU3GVK6` on the SM-G7810, `G781NKSU3FVK6` on the SM-G781N. The app
reads these limits from the zip's own `updater-script` and compares `ro.boot.bootloader` the same way as the zip does
(`verify_no_downgrade`), but before the phone restarts instead of at the end with error E3003.

**Format Data.** Data is kept only when Raito ROM is installed over Raito ROM. The app recognises Raito ROM in the running
Android by what only this ROM has (`ro.raito.thermal_profiles` or `init.raito.repair.sh`), and releases before 2026.12.15 by the date
in `ro.unica.version`. One case still needs
Format Data: going back to an older release with a lower kernel level or Android version, because the phone's key storage
refuses it. The level is read from the `boot` partition and from `boot.img` in the zip.

When the phone is connected in recovery or sideload mode, the installed ROM cannot be read. The app then asks: Raito ROM,
Format Data already done, or another ROM. It does not guess, `--yes` does not skip the question, and "Format Data done" is
refused when the data partition is not empty.

When something is needed first, the app stops, sends nothing and shows the steps. It only reads (`getprop`, file checks, the
boot header); it never formats or wipes anything and does not turn root modules off. For an update it also lists root
tools and modules in `/data/adb` that stay on the phone, with the Volume Down rescue from the Raito README.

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

A released exe must not contain the paths of the machine it was built on: set
`RUSTFLAGS="--remap-path-prefix=$HOME=~ --remap-path-prefix=$PWD=."` for it.

The tests include end-to-end runs against a fake adb (`examples/fake_adb.rs`) that check the same adb commands are
issued in the expected order.

To add a language, translate every text of `lang/keys.json` into `lang/<code>.json` and add the code to `src/lang.rs`; the
tests check that no text and no value is missing.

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
- Signed Windows exe, and a release workflow that builds and attaches it to GitHub Releases.
- Right-to-left text in the window, for an Arabic translation.
