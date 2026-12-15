# pico-google-photos

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-1.85+-orange)
![Platform](https://img.shields.io/badge/Platform-Raspberry%20Pi%20Zero%202%20W%20%2F%203%20%2F%204%20%2F%205-red)

Rust-supervised Chromium kiosk that loads the **Google Photos mobile UI** on a Raspberry Pi — **no desktop environment, no X11**.

Repo: <https://github.com/kethanva/pico-google-photos>

Inspired by [pico-gallery](https://github.com/kethanva/pico-gallery). Where pico-gallery renders JPEGs directly to KMS/DRM, this project takes the opposite path: it spawns a tiny Wayland kiosk compositor ([Cage](https://github.com/cage-kiosk/cage)) and runs Chromium inside it. The mobile Google Photos UA is forced so the lightweight phone PWA is served instead of the desktop bundle.

---

## Target

- **Hardware:** Raspberry Pi Zero 2 W / Pi 3 (or newer). Pi 4 / Pi 5 also fine.
- **OS:** Raspberry Pi OS Lite (Bookworm, 64-bit) — see [Recommended OS](#recommended-os) below.
- **Display:** HDMI / DSI, direct KMS.

---

## Recommended OS

**Use Raspberry Pi OS Lite (Bookworm, 64-bit).** It is the smallest officially-supported image that ships everything `pico-google-photos` needs, with no desktop, no display manager, and no X server.

Download: <https://www.raspberrypi.com/software/operating-systems/> → "Raspberry Pi OS Lite (64-bit)".

| Why it wins on a Pi Zero 2 W |
|------------------------------|
| Boots to a TTY in ~12 s, idles around 130 MB RAM — leaves ~370 MB free for Chromium. |
| 64-bit kernel — Zero 2 W's Cortex-A53 is 64-bit native; 32-bit ABI wastes cycles. |
| `cage`, `chromium`, `seatd`, `libdrm`, `libgbm`, `libgles2` all in apt — no manual builds. |
| HDMI on/off scheduling works out of the box: console blanking under KMS, `vcgencmd` under fkms. |
| KMS/DRM is the default video stack — no fakeKMS, no `Xorg`, no overlays to disable. |
| `gpu_mem` and `dtoverlay=vc4-kms-v3d` honoured by `/boot/firmware/config.txt`. |

### Why not the alternatives

| OS | Idle RAM | Verdict |
|----|---------|---------|
| **Raspberry Pi OS Lite 64-bit (Bookworm)** | ~130 MB | **Recommended.** Best Cage + Chromium support, smallest official image. |
| Raspberry Pi OS Lite 32-bit | ~120 MB | Works but loses 64-bit perf on Zero 2 W. Pick only if forced (Pi Zero W / Pi 1). |
| Raspberry Pi OS *with desktop* | ~400 MB | Wastes RAM on LXDE you never see. Don't. |
| DietPi (Bookworm) | ~60 MB | Lightest option — viable for power users. Install `cage` + `chromium` via `dietpi-software`. Less tested with this project. |
| Ubuntu Server 24.04 (arm64) | ~200 MB | Heavier base; Chromium ships as snap which doesn't work in Cage. Skip. |
| Alpine Linux (aarch64) | ~40 MB | Smallest, but Chromium support on aarch64 musl is patchy and `vcgencmd` is unavailable. Not recommended. |
| Buildroot custom | <30 MB | Theoretical minimum — high maintenance, you'd lose `apt`. Only for embedded shops. |

### First-flash checklist (Raspberry Pi OS Lite 64-bit)

1. Flash with **Raspberry Pi Imager**. In the customisation pane:
   - Set hostname (e.g. `photo-frame`).
   - Enable SSH with a key.
   - Set Wi-Fi SSID + password (Zero 2 W has no Ethernet).
   - Set locale and timezone.
2. Boot, SSH in, then:
   ```bash
   sudo apt-get update && sudo apt-get -y full-upgrade
   sudo apt-get install -y git
   git clone https://github.com/kethanva/pico-google-photos.git
   cd pico-google-photos
   ./install.sh
   sudo reboot
   ```
3. After reboot the kiosk auto-launches. Plug a USB keyboard and mouse into the Pi once to sign in to Google (see [First boot](#first-boot)).

---

## How it works

```
systemd (tty7)
  └─ pico-google-photos          (Rust supervisor)
       └─ cage -s --             (Wayland kiosk compositor)
            └─ chromium          (--kiosk --ozone-platform=wayland + mobile UA)
                 └─ photos.google.com  (mobile PWA)
```

The supervisor:
- spawns `cage … -- chromium …` as a single child,
- restarts the session on crash with exponential backoff (3 s, doubling to 60 s; reset after 2 minutes of healthy uptime),
- stops sessions gracefully: SIGTERM to Chromium first (so cookies and the Google login are flushed to disk), then Cage, and SIGKILL only as a last resort,
- clears a stale Chromium profile lock at startup (a power cut or a hostname change leaves one, and Chromium would show a "profile in use" dialog instead of your photos),
- optionally reloads on a configurable interval,
- turns the display off/on at scheduled times: console blanking under full KMS, `vcgencmd display_power` on fkms/legacy (only on transitions; see [Scheduled display off](#scheduled-display-off)).

---

## Install

On the Pi:

```bash
git clone https://github.com/kethanva/pico-google-photos.git
cd pico-google-photos
./install.sh
```

The installer:

| Step | Action |
|------|--------|
| 1 | Resolves the latest release tag and picks the build for the OS architecture (64-bit, 32-bit ARMv7, or ARMv6 on a Pi Zero W / Pi 1; decided by `dpkg`, since 32-bit Raspberry Pi OS can run a 64-bit kernel) |
| 2 | Installs `cage`, `chromium` (or `chromium-browser` on Bullseye), `seatd`, `dbus`, codecs, runtime libs |
| 3 | Downloads the prebuilt release tarball and verifies its `.sha256` |
| 4 | Installs the supervisor to `/usr/local/bin/pico-google-photos` |
| 5 | Installs `pico-google-photos.service` with `User=` set to the invoking user |
| 6 | Makes sure the `video`, `render`, `input`, `seat`, `_seatd` groups exist (the unit needs them) and adds the user |
| 7 | Enables `dbus` and `seatd`; frees `tty7` (masks `getty@tty7`); sets `multi-user.target` as default |
| 8 | Seeds `~/.config/pico-google-photos/config.toml` (left alone if it exists) |
| 9 | Sets `gpu_mem=128` in `/boot/firmware/config.txt` (or `/boot/config.txt`) if unset |
| 10 | Enables the service and (re)starts it, so re-running the installer upgrades in place |

Run it as the normal user that should own the kiosk (not root: Chromium will not run as root without `--no-sandbox`).

---

## First boot

Chromium opens straight to `photos.google.com`, which redirects to the Google login screen. Sign in once with a USB keyboard and mouse (or a touchscreen) plugged into the Pi; they can be unplugged afterwards. The session cookies and profile persist at `~/.local/share/pico-google-photos/profile`. On every subsequent boot the kiosk drops directly into your library.

---

## Config

`~/.config/pico-google-photos/config.toml`:

```toml
[browser]
url               = "https://photos.google.com/"
user_agent        = "Mozilla/5.0 (Linux; Android 13; Pixel 5) AppleWebKit/537.36 Chrome/120 Mobile Safari/537.36"
# profile_dir     = "/srv/pico-google-photos/profile"  # default: ~/.local/share/pico-google-photos/profile; "~/" works
chromium_binary   = "chromium"          # Bookworm; use "chromium-browser" on Bullseye
reload_every_secs = 0          # 0 = never; e.g. 3600 reloads hourly
extra_flags       = []         # appended to Chromium args; --enable-features / --disable-features / --js-flags are merged with the defaults

# Tuning toggles (defaults target Pi Zero 2 W / Pi 3)
app_mode        = true   # launch via --app=URL (chromeless window)
disable_gpu     = true   # --disable-gpu + --disable-software-rasterizer (safest on Pi Zero)
ephemeral_cache = true   # --disk-cache-dir=/dev/null (no SD-card writes)
low_ram         = true   # process limits + small JS heap

[display]
compositor   = "cage"
cage_flags   = ["-s"]
power_method = "auto"   # "auto" | "console" | "vcgencmd" | "none" — see "Scheduled display off" below

[schedule]
enabled  = false
on_time  = "07:00"
off_time = "23:00"
```

Every key is optional; anything left out takes the default shown. A misspelt key, or one under the wrong `[section]`, is logged as a warning (`unknown setting … ignored`) rather than silently dropped.

### Tuning toggles

| Toggle | `true` (default) | `false` |
|---|---|---|
| `app_mode` | `--app=URL` — chromeless window, no address bar | bare URL, kiosk fullscreen |
| `disable_gpu` | `--disable-gpu --disable-software-rasterizer` — software-rendered, safest on Pi Zero | GPU raster + ignore blocklist |
| `ephemeral_cache` | `--disk-cache-dir=/dev/null` — zero SD-card writes | on-disk cache (32 MB when `low_ram`) |
| `low_ram` | `--process-per-site`, renderer cap 2, JS heap 128 MB, `--disable-dev-shm-usage` | Chromium defaults |

### The default flag set

With every toggle on (factory default), the supervisor launches Cage with this Chromium command line (from `--print-args`; the profile path depends on the service user):

```bash
cage -s -- chromium \
  --kiosk \
  --no-first-run \
  --no-default-browser-check \
  --noerrdialogs \
  --disable-infobars \
  --disable-session-crashed-bubble \
  --overscroll-history-navigation=0 \
  --password-store=basic \
  --autoplay-policy=no-user-gesture-required \
  --ozone-platform=wayland \
  --user-data-dir="$HOME/.local/share/pico-google-photos/profile" \
  --user-agent="Mozilla/5.0 (Linux; Android 13; Pixel 5) AppleWebKit/537.36 Chrome/120 Mobile Safari/537.36" \
  --disable-gpu \
  --disable-software-rasterizer \
  --disable-dev-shm-usage \
  --process-per-site \
  --renderer-process-limit=2 \
  --memory-pressure-off \
  --disk-cache-dir=/dev/null \
  --disk-cache-size=1 \
  --media-cache-size=1 \
  --enable-features=UseOzonePlatform \
  --disable-features=Translate,TranslateUI,InfiniteSessionRestore \
  --js-flags=--max-old-space-size=128 \
  --app=https://photos.google.com/
```

`extra_flags` are inserted before the three list switches. Any `--enable-features`, `--disable-features` or `--js-flags` among them is merged into that list rather than replacing it, because Chromium only keeps the last copy of a switch.

Inspect the exact argv any time:

```bash
pico-google-photos --print-args
```

### Scheduled display off

With `[schedule] enabled = true`, the supervisor stops Cage + Chromium at `off_time`, switches the panel off, and starts everything again at `on_time`. An `on_time` later than `off_time` wraps past midnight (`"22:00"` to `"06:00"` is on overnight); equal times mean always on. Times are the Pi's local time. How the panel is switched off depends on the video driver, set by `dtoverlay=` in `config.txt`:

| Driver | What works | `power_method` |
|---|---|---|
| Full KMS (`vc4-kms-v3d`, Bookworm default) | Console blanking: the kernel turns the HDMI output off. `vcgencmd display_power` does nothing here. | `console` |
| Fake KMS (`vc4-fkms-v3d`) / legacy firmware | `vcgencmd display_power` | `vcgencmd` |

The default, `auto`, does both, so it works with either driver. Console blanking needs no root and no extra packages, but it does need the kiosk's VT as the supervisor's controlling terminal. The shipped unit sets this up (`StandardInput=tty`, `TTYPath=/dev/tty7`). If you run the supervisor some other way, it logs one warning and stops trying console blanking; with `auto`, `vcgencmd` still runs.

### Pi 4 / Pi 5 tuning

Flip `disable_gpu = false` to enable GPU raster, hardware video decode, and smoother grid scrolling. Keep `low_ram = false` on Pi 4 (2 GB+) for full renderer parallelism.

```toml
[browser]
disable_gpu     = false
low_ram         = false
ephemeral_cache = false
```

### Pi Zero 2 W tuning

- Keep every toggle at its default (`true`).
- `gpu_mem=128` is set automatically by the installer.
- Boot from a fast SD card or USB SSD — Chromium cold-start is I/O-bound.

---

## Why the mobile UA?

The desktop Google Photos bundle is heavy: large React tree, eager prefetch, multiple worker threads. The phone PWA is purpose-built for low-power devices — smaller JS payload, lazy image decode, simpler scroll virtualisation. Spoofing **Pixel 5 / Chrome Mobile** forces Google to serve that bundle. The result on a Pi Zero 2 W is roughly a 2–3× drop in steady-state RAM and a noticeably smoother grid scroll.

---

## Commands

```bash
# Tail logs
journalctl -u pico-google-photos.service -f

# Restart
sudo systemctl restart pico-google-photos.service

# Inspect the exact Chromium argv the supervisor would launch
pico-google-photos --print-args

# Override config path
pico-google-photos --config /path/to/config.toml

# Diagnose a kiosk that won't come up (read-only checks), from the cloned repo
./debug-browser.sh

# Remove the service and binary (config and Google login are kept)
./uninstall.sh
```

---

## Development

```bash
# Clone
git clone https://github.com/kethanva/pico-google-photos.git
cd pico-google-photos

# Build (any host: Linux, macOS, Windows)
cargo build

# Lint
cargo clippy --all-targets -- -D warnings

# Unit tests (arg builder, schedule window, config, backoff, process tree)
cargo test

# Cross-compile for Raspberry Pi (aarch64), as the release workflow does;
# needs Docker or Podman. Plain `cargo build --target …` also needs a cross linker.
cargo install cross --locked
cross build --release --target aarch64-unknown-linux-gnu
```

The supervisor compiles, tests and runs `--print-args` on any platform (Linux, macOS, Windows); spawning Cage + Chromium only works on Linux with the right packages installed. CI (`.github/workflows/ci.yml`) runs clippy, the tests, a type-check for the Pi targets and shellcheck on every push and pull request.

### Layout

```
pico-google-photos/
├── Cargo.toml
├── Cargo.lock              # committed for reproducible bin builds
├── LICENSE
├── README.md
├── config.example.toml
├── install.sh              # Raspberry Pi installer
├── uninstall.sh
├── debug-browser.sh        # on-device diagnostics (read-only)
├── release.sh              # bump version, tag, push → release workflow
├── pico-google-photos.service
├── .github/workflows/      # ci.yml (clippy, tests, shellcheck), release.yml (cross builds)
└── src/
    ├── main.rs             # CLI, supervise loop, signals, restart backoff
    ├── config.rs           # TOML schema + defaults
    ├── chromium.rs         # kiosk arg builder (toggle-driven)
    ├── compositor.rs       # spawn Cage + Chromium; graceful shutdown via /proc tree
    ├── display_power.rs    # panel off/on: console blank (KMS) + vcgencmd (fkms)
    └── schedule.rs         # on/off-time window with cross-midnight wrap
```

---

## Troubleshooting

### `E: Package 'chromium-browser' has no installation candidate`

You are on **Raspberry Pi OS Bookworm**, which renamed the package to `chromium`. The installer in this repo handles that automatically — pull the latest `main` and rerun:

```bash
git pull
./install.sh
```

If you are running the supervisor against an older config that still says `chromium_binary = "chromium-browser"`, the supervisor will detect the mismatch and fall back to `chromium` at runtime (a `WARN` is logged). To silence the warning, edit `~/.config/pico-google-photos/config.toml`:

```toml
chromium_binary = "chromium"   # Bookworm
# chromium_binary = "chromium-browser"  # Bullseye / Buster
```

### Cage exits immediately with `seatd not running`

```bash
sudo systemctl enable --now seatd
sudo usermod -aG video,render,input "$USER"   # Debian's seatd socket belongs to group video
# log out, log back in, or reboot
```

### Screen stays on (or shows a text console) outside the on-window

- Check the log around `off_time`: `journalctl -u pico-google-photos.service | grep -iE 'console|vcgencmd|on-window'`.
- `console blanking unavailable (…)`: the supervisor is not running with the kiosk VT as stdin. Use the shipped unit, or set `power_method = "vcgencmd"` on fkms.
- On fkms or legacy firmware, check `vcgencmd display_power` prints `display_power=0` while off.
- Some TVs keep the backlight on with "no signal" until their own standby timer fires. That is the TV, not the Pi.

### Black screen, but the service is running

Confirm the Pi booted to console (not desktop):

```bash
sudo systemctl get-default     # should print: multi-user.target
sudo systemctl set-default multi-user.target
sudo reboot
```

---

## Recent changes

| Date | Change |
|------|--------|
| 2026-05-21 | **Initial public release.** Pixel-5 mobile UA, `app_mode`/`disable_gpu`/`ephemeral_cache`/`low_ram` toggles, Cage+Chromium supervision, schedule + reload loop. |
| 2026-05-21 | Switched default UA from Pixel 7 to Pixel 5 (matches the canonical low-end kiosk recipe). |
| 2026-05-21 | Added `app_mode` (`--app=URL`), `disable_gpu` (software render), `ephemeral_cache` (`--disk-cache-dir=/dev/null`). |
| 2026-05-21 | Added MIT `LICENSE`. Committed `Cargo.lock` for reproducible binary builds. |
| 2026-12-15 | Graceful session shutdown (Chromium before Cage, no orphaned processes; `KillMode=mixed`), exponential restart backoff, signal-interruptible waits, display power toggled only on transitions, single-threaded runtime and trimmed dependencies, merged `--enable-features`/`--disable-features`/`--js-flags` from `extra_flags`. Scheduled display-off now works under full KMS (console blanking; new `[display] power_method`). Example config no longer pins `profile_dir` to `/home/pi`. Installer: survives network hiccups, pins downloads to one tag, restarts the service on upgrade, creates the `_seatd` group the unit needs. Uninstaller: reliable service detection. CI: test job, prebuilt `cross`, working build cache. |
| 2026-12-15 | Unknown config keys are logged instead of silently ignored; `profile_dir` accepts `~/`. The stale Chromium profile lock is cleared by the supervisor at the configured `profile_dir` (previously a unit `ExecStartPre` that only knew the default paths). New profile directories are created `0700`. Manual release runs build the requested tag; CI type-checks the armv6 target. Minimum Rust is 1.85 (declared in `Cargo.toml`). |
| 2026-12-15 | **Keyboard, mouse and touch now work in the kiosk**: the unit set `WLR_BACKENDS=drm`, which leaves out wlroots' libinput backend, so the Google sign-in was impossible; it is now `drm,libinput`. Installer picks the build by the OS architecture, fixing 32-bit Raspberry Pi OS on a 64-bit kernel. SIGHUP stops the session cleanly. `debug-browser.sh`: no false FAIL for a masked `getty@tty7`, binary check runs the binary, correct `cage`/`seatd` version probes, flags a unit without libinput. |

---

## Acknowledgements

- [pico-gallery](https://github.com/kethanva/pico-gallery) — display power schedule + installer patterns reused here.
- [Cage](https://github.com/cage-kiosk/cage) — the kiosk compositor that makes "no X11" viable.
- [Chromium](https://www.chromium.org/) — the browser engine doing all the actual work.

---

## License

MIT — see [LICENSE](LICENSE).
