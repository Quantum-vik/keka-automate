# Auto-Keka

[![Rust](https://github.com/Quantum-vik/keka-automate/actions/workflows/rust.yml/badge.svg)](https://github.com/Quantum-vik/keka-automate/actions/workflows/rust.yml)

Auto-Keka clocks you in and out of [Keka](https://www.keka.com/) on schedule, Monday to Friday, on Linux, macOS and
Windows. It punches through Keka's own web API with the session you signed in with, keeps that session fresh, and
reminds you when it needs you: a missing clock-out, or a sign-in that has run out. A small desktop window shows the
week, your history and the next punch.

One native binary; nothing else to install.

## Install

Download your OS's file from the [releases](https://github.com/Quantum-vik/keka-automate/releases):

| OS      | File                        | Run                                                         |
| ------- | --------------------------- | ----------------------------------------------------------- |
| Linux   | `Auto-Keka-x86_64.AppImage` | `chmod +x Auto-Keka-x86_64.AppImage`, then open it          |
| macOS   | `Auto-Keka-macos.dmg`       | drag `Auto-Keka.app` to Applications, then open it          |
| Windows | `Auto-Keka.exe`             | move it somewhere permanent (e.g. `Documents`), then open it |

Keep the app where you first open it: the schedules launch it from there. `SHA256SUMS.txt` lists each file's hash.
The first run asks for your license key, your Keka address (`https://<company>.keka.com`) and your punch times.

## Sign-in

Auto-Keka stores no password. **Sign in to Keka** opens a Chrome window (a pinned Chrome for Testing build the
app downloads once and checks) on your company's Keka page; sign in there the usual way: Microsoft, password or OTP.
Once Keka's page holds its tokens, the app saves them with Keka's cookies to `session.json` in its data folder and
closes the window. From then on it refreshes the token itself, and asks you to sign in again only when Keka requires
it.

Data folder (`.env`, `session.json`, `logs/`):

- Linux: `~/.local/share/Auto-Keka/`
- macOS: `~/Library/Application Support/Auto-Keka/`
- Windows: `%APPDATA%\Auto-Keka\`

## Schedules

Saving your times installs the jobs with the OS's own scheduler (systemd user timers or cron on Linux, launchd on
macOS, Task Scheduler on Windows). They run with the window closed:

| Job       | When                                       | Runs                              |
| --------- | ------------------------------------------ | --------------------------------- |
| Clock in  | your in time (`KEKA_IN_TIME`), Mon–Fri     | `Auto-Keka --punch in --scheduled`  |
| Clock out | your out time (`KEKA_OUT_TIME`), Mon–Fri   | `Auto-Keka --punch out --scheduled` |
| Watchdog  | every 6 hours                              | `Auto-Keka --check`               |
| Dashboard | at login                                   | `Auto-Keka`                       |

A punch skips your days off and paused days, retries when Keka is unreachable, and stops if you already punched by
hand. `Auto-Keka --help` lists the commands.

## Build from source

The toolchain is pinned in `rust-toolchain.toml`; `cargo` installs it on first use. On Linux, install
`libxkbcommon-dev` and `libwayland-dev` first.

```sh
cargo build --release -p auto-keka     # target/release/auto-keka
cargo test --workspace
packaging/make_appimage.sh target/release/auto-keka packaging/icon.png Auto-Keka-x86_64.AppImage
```

Releases are built by `.github/workflows/release.yml` from a `v2.N.N-alpha.N` tag; `packaging/SIGNING.md` covers the
optional signing secrets.

## Design

- `LLD/auto-keka-2-rust/`: the 2.0 low-level design (PDF and HTML).
- `RUST_PLAN.md`: the rewrite plan, its decisions and the compatibility contract with 1.0.
- `tools/gen_license.py`: seller-only license key tool (`pip install -r tools/requirements.txt`).
