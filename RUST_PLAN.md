# Auto-Keka 2.0 — Rust rewrite plan

Branch: `rust-rewrite` (from `main` @ `b216177`, v1.0.24). Written 11 Dec 2026.

**Goal.** Replace the Python app with a Rust one that:

- punches through Keka's own JSON API instead of clicking the page;
- opens a browser only to sign in, as a visible window where the user signs in to Keka (OAuth);
- shows its window with [Rune](https://github.com/anomalyco/rune).

**The rule.** v2.0 is a drop-in upgrade. Existing installs, schedules, sessions and sold licenses keep working, and
1.0.24 stays a one-file rollback.

## Decisions taken

| Decision            | Choice                                                                                                                |
| ------------------- | --------------------------------------------------------------------------------------------------------------------- |
| Language            | Rust, one Cargo workspace                                                                                             |
| Desktop UI          | Rune, pinned to one `dev` SHA (currently `bf4d0641256101a555dff97b78e383d4a8830952`)                                  |
| macOS Swift client  | **Dropped**. Rune is native on macOS (menu bar via `App::tray`)                                                       |
| Punch and status    | Keka JSON API with a Bearer token, not page clicks                                                                    |
| Sign-in             | **OAuth in a visible window.** The app opens Keka's own sign-in page in Chrome for Testing (downloaded into the app's private folder, driven via CDP); the user signs in with Microsoft, password or mobile OTP; Keka's page runs its own OIDC + PKCE flow, and the app exports the tokens it stores. Refresh tokens keep the app signed in after that. No stored password, no captcha OCR |
| Phone remote        | Kept. The Rust HTTP server serves the existing `ui/index.html` and its fetch shim, so the phone page is not rewritten |
| Python seller tools | `tools/gen_license.py` and the license manager stay in Python (seller-only, never shipped)                            |

## Open decisions (answer before the phase named)

1. ~~Should `--punch` require a valid license?~~ **Decided 11 Dec: no, as in 1.0.24. Amended 12 Dec for monthly
   plans:** a key with an expiry date that has passed (by Keka's date) blocks punches. Lifetime keys still never block
   a punch. See Phase 12.
2. **Commit `feat/license-manager` first?** (Phase 1) The license fixtures are minted with `gen_license.py`. Decided
   12 Dec: yes, before the first monthly key is sold (Phase 12 needs its renew).
3. **Drop `--serve` and `sidecar.json`?** (Phase 8) Only the Swift client used them. The plan below drops them and
   moves the smoke test to `--version` plus a headless `--snap`.
4. ~~Keep the password in `.env`?~~ **Decided 11 Dec: OAuth sign-in, no stored password.** 2.0 never writes
   `KEKA_PASSWORD`. An existing value in `.env` is left alone (1.0.24 still uses it after a rollback) and only read if
   the password fallback in Phase 5 is ever built.
5. **Build the password + captcha fallback?** (after Phase 3's shadow run) Only if the shadow run shows refresh tokens
   dying while nobody is at the machine, so unattended re-login is really needed.
6. **Does a missing key block punches too?** (Phase 12) If not, a lapsed monthly user can delete `license.key` and
   punches resume. Blocking it is safe only if every sold user already has a key on disk (the window gate makes setup
   impossible without one; a 1.0 install set up with `keka_setup.py` alone may not).

## What we know about Keka (read-only probes, 9–11 Dec 2026)

Verified:

- **API base:** `https://<tenant>.keka.com/k/attendance/api/mytime/attendance/`. Responses are wrapped as
  `{data, succeeded, message, errors}`. Auth is `Authorization: Bearer <access_token>`.
- **`GET summary`:** one row per day, 31 rows. The fields that matter are `attendanceDate`, `firstLogOfTheDay`,
  `lastLogOfTheDay` and `validInOutPairs[{inTime, outTime, totalDuration}]`.
  - Clocked in (11 Dec): `validInOutPairs = []`, and `firstLogOfTheDay = lastLogOfTheDay = 11:55:46`.
  - Clocked out (10 Dec): one pair, `11:00:09 → 20:00:11`.
- **`GET getcurrentdate`:** Keka's own date and time. Use it to pick today's row.
- **`GET attendancecapturescheme`:** this tenant has `manualWebClockinEnabled: true`,
  `requireLocationForWebClockIn: false`, `ipRestrictedForManualClockin: false`.
- **Clock-in call** (from Keka's JS): `saveWebclockinAttendanceRequest = (e,i) => post(`${attendanceApiUrl}/webclockin`, e, i)`,
  i.e. `POST …/attendance/webclockin`. The body is the page's `punchDetails`: `punchStatus` (In/Out),
  `manualClockinType = WebClockIn`, plus a timestamp. **The exact fields are not yet captured.**
- **Sign-in page** (read-only probe, 11 Dec): `app.keka.com/Account/Login` offers **Continue with Microsoft**,
  **Continue with Password** and **Continue with Mobile**. The tenant page redirects there through
  `/connect/authorize` with `response_type=code`, `redirect_uri=https://<tenant>.keka.com`, PKCE and a nonce.
- **Sign-in:** OIDC authorization code with PKCE.
  - Issuer `https://app.keka.com`, token endpoint `https://app.keka.com/connect/token`, which supports `refresh_token`.
  - Client id `987cc971-fc22-4454-99f9-16c078fa7ff6`, scope `offline_access kekahr.api hiro.api`.
  - The browser stores `access_token`, `expires_at`, `refresh_token` and `id_token` in localStorage.
  - The access token had ~17 h left when read.

Phase 0 results (11 Dec 2026, after the 20:00 clock-out):

- **U2, done.** One `POST https://app.keka.com/connect/token` with form fields `grant_type=refresh_token`,
  `refresh_token`, `client_id`.
  - The request needs a browser `User-Agent`. With Python's default User-Agent, the Azure Application Gateway in
    front answers `403` before Keka sees the request. The adapter sends a Chrome UA and `Origin`/`Referer` of the
    tenant.
  - The response is `200` with `access_token`, `refresh_token`, `id_token`, `expires_in: 86400`,
    `token_type: Bearer` and `scope: openid offline_access kekahr.api hiro.api`.
  - **The refresh token rotates** on every refresh. Write back `access_token`, `refresh_token`, `id_token`,
    `expires_at` and `access_token_stored_at` / `id_token_stored_at`, all in epoch ms, under `session.lock`.
  - The old refresh token is never reused: reuse may revoke the whole token family.
  - After the rewrite, 1.0.24's page load still signed in, and `summary` returned 200 with the new token.
  - Still unknown: how long a refresh token lives unused. Phase 4 assumes it is at least a weekend; the shadow log
    records each refresh.
- **U3, mostly done.** Each summary row has `timeEntries[]` with `timestamp`, `punchStatus` (**0 = In, 1 = Out**),
  `manualClockinType` (1 = web), `attendanceLogSource`, `isDeleted`.
  - Rule: **clocked in ⇔ the last entry of today's row that is not deleted has `punchStatus == 0`.** This replaces the
    pair hypothesis.
  - Clocked out (11 Dec): entries `0 @11:55:46`, `1 @20:00:12`, one pair.
  - Day off (6 Dec, Sat): `dayType: 2`, no entries.
  - Working day: `dayType: 0`. `getcurrentdate` returns Keka's local time without a zone (`2026-12-11T20:00:41.11`).
  - Still to check: the clocked-in sample, Mon 14 Dec after 11:00.
- **U1, open. Capture plan (decided 11 Dec):** Mon 14 Dec about 10:40 (a fresh window may ask for OTP) the user clocks in by hand in the Rust
  sign-in window on the attendance page while CDP records the `webclockin` request (method, path, body field names and
  value types, response status and shape; no tokens). 1.0.24's 11:00 run then finds the user clocked in and skips.
- **U1 notes:** `webclockin` very likely posts the same fields a time entry has (`punchStatus`,
  `manualClockinType: 1`, a `timestamp`), but this is unconfirmed. To capture: the real request at Mon 14 Dec 20:00.

Evidence for the API route: on 11 Dec the scheduled clock-in caught up at 11:35. The session had expired, so the
page never rendered for 2×120 s, and the punch only landed at 11:55 after a captcha re-login. A refreshed API token
would have punched at 11:35.

## Compatibility contract (2.0 must keep)

| Surface        | Must stay identical                                                                                                                                                               |
| -------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| CLI flags      | `--punch in\|out [--scheduled]`, `--check`, `--version`, `--app-path`, `--machine-id`, `--help`                                                                                   |
| Exit codes     | 0 ok, 1 retryable failure, 2 needs the user (sign in again)                                                                                                                        |
| CLI arguments  | 2.0 change: a positional argument (`Auto-Keka foo`) exits 2 instead of opening the window; nothing launches the app with arguments, and a typo in a headless run must not open a window that hangs |
| Data dir       | Linux `$XDG_DATA_HOME\|~/.local/share/Auto-Keka`, macOS `~/Library/Application Support/Auto-Keka`, Windows `%APPDATA%\Auto-Keka`                                                  |
| Files          | `.env` keys, `history.jsonl` lines `{ts,time,date,kind,msg}`, `timeoff.json`, `paused.flag`, `failure_dismissed`, `license.key`, `remote_token`                                   |
| `session.json` | Stays in Playwright storage-state format (`cookies[]`, `origins[].localStorage[]`). Only one writer at a time, under `session.lock`, so 1.0.24 can still read it after a rollback |
| License        | Same key format (`b64url(payload).b64url(sig)`, claims `n e x p m`), same public key, and **byte-identical `machine_id()`** on every OS                                           |
| Schedules      | Same job names (`keka-punch-in/out/check`, `com.keka.*`, `\Keka\*`) and the same binary path, so an upgrade rewrites them in place                                                |
| Phone API      | `GET /`, `/api/state`, `/events` (SSE), `POST /api/<op>`, `?t=` token, `kt` cookie, the same state JSON keys                                                                      |
| Browsers       | Private folder `…/Auto-Keka/ms-playwright` (Windows `%LOCALAPPDATA%`)                                                                                                             |

## Architecture

Four crates, one per layer. Cargo's dependency graph enforces the split.

| Crate         | Layer                         | Owns                                                                                           | Must not depend on                       |
| ------------- | ----------------------------- | ---------------------------------------------------------------------------------------------- | ---------------------------------------- |
| `keka-domain` | Domain                        | Types and pure rules: punch state, windows, retry policy, license claims, stats                | tokio, reqwest, files, Rune (plain sync) |
| `keka-app`    | Business logic (BLL)          | Services (punch, auth, watchdog, status, settings, license, shadow) and the port traits        | `keka-infra`, reqwest, file system, Rune |
| `keka-infra`  | Adapters (data services, IO)  | File-backed repositories, Keka HTTP client, browser sign-in, OS scheduler, notifier, machine id | Rune, axum                               |
| `auto-keka`   | Presentation + wiring         | CLI, Rune window, phone server, `wiring.rs` (the one place that builds live adapters)           | (top layer)                              |

- **Ports.** `keka-app/src/ports.rs` declares `KekaApi`, `TokenEndpoint`, `SessionRepo`, `SettingsRepo`, `PunchFiles`,
  `Scheduler`, `Notifier` and `Clock`. A service takes only the ports it uses, as plain generics or one small struct of
  them (`PunchServices`); there is no global `Ports` bundle (static dispatch, no `async-trait`). Port methods return
  `impl Future + Send`. `keka-infra` implements them; tests use the fakes in `keka-app/src/test_fakes.rs`, and the
  window's data commands go through `auto-keka/src/ui/bridge.rs` to the infra stores.
- **Data services.** One repository per file (`session.json`, `.env`, `history.jsonl`, `timeoff.json`, `paused.flag`,
  `license.key`, `remote_token`). All share one atomic writer (`.tmp` + rename, 0600) and `session.lock`.
- **Timer runs need no display.** `main.rs` parses the CLI before any UI init; `--punch` / `--check` go straight to the
  services.
- **Async boundary.** Domain is synchronous. Services and adapters are async on tokio. CLI paths use a current-thread
  runtime and `block_on`; the window starts one multi-thread runtime before Rune, and UI commands come back as new
  state through a Rune `AppHandle` wake.
- **Notifications** use `notify-rust` in `keka-infra`, because punches run without a Rune event loop.
- **Logs** use `tracing` to `logs/auto-keka.log` (1 MB × 3) and `logs/keka_punch_{in,out}.log`. Never tokens or bodies.

### Source tree

Modules use `name.rs` beside a `name/` folder, never `mod.rs`.

```
keka-automate/                       branch rust-rewrite
├── Cargo.toml                       workspace: members, [workspace.package], [workspace.dependencies],
│                                    [workspace.lints], [patch.crates-io] for Rune at bf4d064…
├── Cargo.lock
├── rust-toolchain.toml              channel 1.99.1 (Rune's pin), clippy, rustfmt
├── rustfmt.toml  clippy.toml        style_edition = "2024"; unwrap allowed in tests
├── crates/
│   ├── keka-domain/src/             types and rules; no IO, no async
│   │   ├── lib.rs                   crate doc, to_hex
│   │   ├── attendance.rs            DaySummary, TimeEntry, TodayState, today_state(as_of)
│   │   ├── punch.rs                 PunchAction, PunchGates, WorkSchedule, decide_scheduled_punch, catch-up rule
│   │   ├── session.rs               AccessToken, RefreshToken, IdToken (redacted Debug), TokenSet
│   │   ├── license.rs               LicenseClaims, MachineId, verify_license_key()
│   │   ├── history.rs  time_off.rs  HistoryEntry/Kind; TimeOff/TimeOffKind
│   │   └── stats.rs                 week strip, stats, CSV rows, last failure, unclosed day
│   ├── keka-app/src/                business logic (BLL)
│   │   ├── lib.rs  error.rs         AppError → exit codes 0 / 1 / 2
│   │   ├── ports.rs                 the traits above
│   │   ├── punch.rs                 run_punch: gates, retries, lock, Punched / Skipped(reason)
│   │   ├── auth.rs                  obtain_access_token: token → refresh under the lock → NeedsSignIn
│   │   ├── schedule.rs              apply_schedule: install, then save; roll back on failure
│   │   ├── watchdog.rs  shadow.rs   --check; read-only shadow decision
│   │   └── test_fakes.rs            in-memory fakes for the tests
│   ├── keka-infra/                  adapters: data services and outside systems
│   │   ├── src/
│   │   │   ├── lib.rs  paths.rs
│   │   │   ├── store.rs  store/     atomic.rs lock.rs env_file.rs session_file.rs history_file.rs time_off_file.rs
│   │   │   │                        (store.rs: pause flag, failure-dismissed, license key, remote token)
│   │   │   ├── keka.rs  keka/       client.rs (KekaApi)  token.rs (TokenEndpoint)  dto.rs
│   │   │   ├── browser.rs  browser/ chrome_for_testing.rs  signin.rs (visible window, wait for tokens, export)
│   │   │   └── os.rs  os/           machine_id.rs  scheduler.rs  scheduler/ systemd.rs cron.rs launchd.rs
│   │   │                            schtasks.rs autostart.rs   (os.rs: system clock, desktop notifier)
│   │   ├── examples/                refresh_session_once, sign_in_once, capture_clock_in_request
│   │   └── tests/                   wiremock fake Keka, temp data folders, fixtures
│   └── auto-keka/                   binary: presentation and wiring
│       ├── src/
│       │   ├── main.rs  cli.rs  logging.rs  wiring.rs
│       │   └── ui.rs  ui/           Rune window (below)
│       └── tests/                   cli.rs (exit codes), ui.rs (headless), snapshots/
├── ui/index.html                    phone page; moves to crates/auto-keka/web/ at cutover
├── fixtures/  packaging/  .github/workflows/
└── tools/                           seller-only Python, unchanged
```

### UI source (`crates/auto-keka/src/ui/`)

Views are pure functions of `UiState`; every action is a `Command` handed to a `keka-app` service through
`bridge.rs`, so no view calls the network.

```
ui.rs                    App setup: 860×760 (min 560×640), frameless, single_instance, tray
ui/
├── state.rs             UiState: today's state, history stats, pause, time off, banners, running commands
├── commands.rs          Command (ClockIn, ClockOut, Refresh, SignIn, ApplySchedule, RepairSchedule, …) and Outcome
├── bridge.rs            Services: runs each Command on tokio, wakes the window with the outcome
├── gates.rs             license → setup → onboarding → main
├── theme.rs             rune-kit Kit from DESIGN.md tokens, light and dark
├── tray.rs              tray / macOS menu bar; close-to-tray only when a tray host shows the icon
├── scenes.rs  tests.rs  named sample states for snapshots; headless tests
├── views.rs  views/     titlebar.rs  license_gate.rs  setup.rs  main_view.rs  onboarding.rs  settings.rs
└── widgets.rs widgets/  status_hero.rs  next_punch.rs  device_pass.rs  week_strip.rs
                         stats_row.rs  activity_list.rs  banners.rs
```

### Coding standards

| Area         | Rule                                                                                                                          | Source                           |
| ------------ | ----------------------------------------------------------------------------------------------------------------------------- | -------------------------------- |
| Formatting   | rustfmt defaults (4 spaces, 100 columns); `rustfmt.toml` only pins `style_edition = "2024"`; CI `cargo fmt --all --check`     | Style Guide, RFC 2436, RFC 3338  |
| Module files | `name.rs` + `name/`, never `mod.rs`; enforced by Clippy `mod_module_files`                                                    | Rust Book ch. 7, Clippy          |
| Naming       | `UpperCamelCase` types/traits, `snake_case` fns/modules, `SCREAMING_SNAKE` consts; crates `keka-app` / `keka_app`             | C-CASE                           |
| Methods      | No `get_` getters; `as_` / `to_` / `into_` conversions; errors named verb–object–`Error` (`ParseClockTimeError`)              | C-GETTER, C-CONV, C-WORD-ORDER   |
| Readable names | Functions are verb phrases saying exactly what they do (`read_history`, `verify_license_key`, `acquire_session_lock`); no `process` / `handle` / `helper`. Variables are full words (`license_key`, not `lk`); units in names (`expires_at_ms`); booleans as questions (`is_expired`); tests named for the behaviour they check | Team rule; Clippy `min_ident_chars`, `many_single_char_names`, `similar_names` |
| Idiomatic Rust | Match 1.0's behaviour on real data, not Python's implementation. Use std and the chosen crates (`trim`, `split_once`, `base64` URL-safe engine, `serde_json`, `std::fs`, `chrono`, std `File::try_lock`) instead of re-creating Python helpers; custom code only where a real input differs, with a one-line comment naming it | Team rule |
| Types        | Newtypes `AccessToken`, `MachineId`, `ClockTime`, `TenantUrl`; enums instead of `bool` args (`PunchAction`)                    | C-NEWTYPE, C-CUSTOM-TYPE         |
| Errors       | One `thiserror` enum per crate, `Error + Send + Sync`; `anyhow` only in the binary; no `unwrap` / `expect` outside tests        | C-GOOD-ERR                       |
| Traits       | `Debug` on every public type; tokens get a redacted hand-written `Debug`; serde only on stored or sent types                  | C-COMMON-TRAITS, C-DEBUG, C-SERDE |
| Comments     | **No redundant or directional comments.** No comment that restates the code, points to a phase or later work, or is a to-do / `ponytail:` note. A comment only says *why*, where the code alone would mislead someone debugging it (a Keka or 1.0.24 quirk, a security reason). Crate docs: one short paragraph in each `lib.rs`; no doc comment is required on other items | Team rule; C-CRATE-DOC |
| Tests        | **Lean tests**: one test per behaviour, not per function or input. A new case first extends its neighbour (a table row, then an assertion, then a fixture variant); a new test function only for a behaviour nothing reaches. No tests for constants, defaults, library behaviour or log wording. Always tested: anything that can lose data or change the user's schedules, contract outputs (job names, exit codes, `session.json` shape), security boundaries | Team rule (`lean-tests`) |
| CI gate      | `CARGO_BUILD_WARNINGS=deny cargo clippy --all-targets --all-features`, `cargo fmt --all --check`, `cargo test --workspace --no-fail-fast` (browser tests on the pinned Chrome for Testing) | Clippy book (Cargo 1.97+)        |

```toml
# Cargo.toml (workspace root); every crate sets `lints.workspace = true`
[workspace.lints.rust]
unsafe_code = "forbid"

[workspace.lints.clippy]
pedantic = { level = "warn", priority = -1 }   # opt-in group, below the individual picks
unwrap_used = "deny"
expect_used = "deny"
print_stdout = "deny"    # the CLI's output uses #[allow(..., reason = "CLI output")]
dbg_macro = "deny"
todo = "deny"
mod_module_files = "deny" # bans mod.rs
missing_errors_doc = "allow"  # no forced boilerplate docs (Comments rule)
missing_panics_doc = "allow"
min_ident_chars = "deny"  # no one-letter names except i, j, x, y
many_single_char_names = "deny"
```

Restriction lints are picked one by one; Clippy warns against enabling the whole group. `clippy.toml` sets
`allow-unwrap-in-tests = true`, `allow-expect-in-tests = true`, and
`allowed-idents-below-min-chars = ["i", "j", "x", "y", "..", "_"]`.

## Phases

Each phase lists its tasks and an exit check. Phases 0–3 come first; after that, the shadow run collects evidence
while the rest is built.

### Phase 0 — Spikes (no Rust app yet)

- **U1:** record one real clock-out request (method, path, body field names; no token or values) from a source run of
  the Python app on this machine during a scheduled punch.
- **U2:** back up `session.json`, then refresh the token once with `curl` against `/connect/token` using the stored
  `refresh_token` and the client id. Record whether it rotates and the new expiry. Write the rotated tokens back
  under the lock.
- **U3:** log `summary`'s today row at clock-in, clock-out, and on a day off. Settle the state rule.
- **CDP check** (needs the user at the machine, about one minute): a 50-line program opens a **visible** Chrome for
  Testing window at the tenant URL; the user signs in with any method; the program waits until the tenant origin's
  localStorage holds `access_token` and `refresh_token`, then exports cookies and localStorage to a scratch file in
  `session.json` shape. Try `chromiumoxide` first, `headless_chrome` if it fails.
- **Exit:** U1–U3 written into this file with real field names. The CDP program reaches the attendance page.

### Phase 1 — Scaffold and golden fixtures

- Cargo workspace with `keka-domain`, `keka-app`, `keka-infra` and `auto-keka`. Rune `[patch.crates-io]` goes in the
  root at the full SHA, and `rune check` passes. Add `rust-toolchain.toml`, `rustfmt.toml`, `clippy.toml` and
  `[workspace.lints]` as in Coding standards.
- CI runs the gate from Coding standards (`fmt --check`, `clippy` with warnings denied, `test`) on Linux, macOS and
  Windows.
- `fixtures/`, generated from the Python app:
  - one synthetic `machine_id` derivation vector. No real id is committed: each OS's CI prints its source text and
    hash, and from Phase 2 CI checks Rust's `--machine-id` against Python's `license.machine_id()` in the same job;
  - license vectors signed with a **throwaway keypair** (the public key is injectable in tests; no real-signed keys are
    committed);
  - samples of `session.json`, `.env` (with a BOM case), `history.jsonl`, `timeoff.json`, and the state JSON.
- **Exit:** CI is green on 3 OSes, and the fixtures are committed.

### Phase 2 — Data layer and license

- Paths, `.env` read/update (BOM, quotes, env-wins for credentials), history append/read, time off, pause,
  failure-dismissed, `session.lock` (std `File::try_lock`: `flock` on unix, `LockFileEx` on Windows, both exclude 1.0's lock), atomic write via
  `tempfile` (unique tmp, 0600, `persist`).
- License verify and `machine_id` for macOS (`ioreg`), Windows (registry `MachineGuid`) and Linux
  (`/etc/machine-id`, `/var/lib/dbus/machine-id`).
- **Exit:** every fixture round-trips. `machine_id` matches Python on all 3 CI OSes, and license vectors give the same
  pass/fail.

### Phase 3 — API read path and the shadow run (walking skeleton)

- `KekaApi::summary`, `today_state` (from U3), `capture_scheme`, plus a typed error enum: 401, 403 policy, 429,
  5xx/network, unexpected-shape.
- `auto-keka --punch in|out --scheduled --shadow`:
  - reads the token from `session.json`;
  - **never refreshes it and never writes anything**;
  - decides punch/skip/wait from the API;
  - appends the decision to `logs/shadow.jsonl`.
- Install shadow timers on this machine only, at the same times as the Python jobs (installed 11 Dec, first run
  Mon 14 Dec), and compare each day with Python's `history.jsonl`.
- **Judged as of its own start.** The shadow takes `started_at` first, uses it for every gate, and reads Keka's state
  only from entries stamped at or before it. 1.0.24's own punch, which lands seconds later, never counts, so the two
  timers can fire together, even on a wake catch-up.
- **Stale token.** The shadow never refreshes. On a 401 it re-reads `session.json` every 60 s for up to 45 min, waiting
  for 1.0.24 to save a fresh token, and records `unreadable` if none comes. Each line carries `expires_at_ms`.
- **Exit:** the shadow decisions match Python's real outcome on 10 consecutive working days, including a catch-up or a
  late start if one happens. A day whose run ended `unreadable` counts only if its local-gate decision matched, and
  at most 3 of the 10 days may be like that.

### Phase 4 — Auth

- `AuthManager::token()`:
  1. use the stored token if it has more than 10 min left;
  2. otherwise refresh (U2) and write the result to `session.json` under the lock;
  3. otherwise, when run by a timer: notify "Sign in to Keka" and exit 2. When the window is open: start the Phase 5
     sign-in.
- One writer for `session.json`. Rotation is written in the same lock section as the refresh.
- **Exit:** tests against a fake token endpoint cover rotate, invalid_grant and 5xx. One real refresh on this machine
  is done with a backup taken first.

### Phase 5 — Browser sign-in

- Download Chrome for Testing (pinned version) into the private folder; repair it if it's missing.
- **OAuth sign-in (default).** Open a visible window at the tenant URL with a fresh profile. Keka's page runs its own
  OIDC + PKCE flow, so the app builds no authorize URL and exchanges no code itself. The user picks Microsoft,
  password or mobile OTP. Poll the tenant origin's localStorage over CDP until `access_token` and `refresh_token`
  appear, then export cookies and localStorage to `session.json` under the lock (Playwright storage-state shape, so
  1.0.24 still reads it), and close the window. **Only Keka cookies are saved** (the tenant host, `keka.com` and its
  subdomains): Microsoft's sign-in cookies would be a whole-Microsoft-365 session on disk (1.0.24 saved every cookie).
  The tab is created directly at the tenant URL; the poll reads storage only when `location.origin` is the tenant. Give up after 10 minutes or when the user closes the window.
- Only the desktop window starts a sign-in. Timer runs and the phone page show "Sign in on the computer".
- **Chrome for Testing 159.0.8154.59**, pinned with a SHA-256 per platform zip (Google publishes none), checked before
  unpacking. It lives in `ms-playwright/cft-<version>`, never `chromium-*`, because 1.0.24's Playwright deletes
  `chromium-*` folders it doesn't own. On Linux it runs without Chrome's sandbox, as 1.0.24's Playwright does
  (Ubuntu 24.04's AppArmor blocks it). `chromiumoxide` logs are hard-capped at `error` in `logging.rs`'s `start_logging`, which every entry point uses:
  its debug output can carry tokens.
- **Password fallback (only if open decision 5 says so):** headless Continue with Password with the `.env`
  credentials, captcha OCR (screenshot → threshold 230 → 4× scale → `tesseract --psm 7 --oem 1`, A–Z0–9,
  5 characters, up to 12 tries); an OTP prompt gives exit 2.
- **Exit:** a real OAuth sign-in on Linux with Microsoft and with password (Windows and macOS in Phase 10). The
  exported `session.json` refreshes (Phase 4), and 1.0.24 loads the attendance page with it.

### Phase 6 — Punch engine

- Port `run_punch`:
  - pause and time-off gates;
  - weekday windows;
  - catch-up after 2 min late;
  - 9 tries, 15 min apart, 2 h deadline, clock-in stops at the out time;
  - stop when the user punched by hand;
  - exit 2 stops the retries;
  - one held notification per run;
  - history kinds `in`/`out`/`info`.
- `_punch_once` via the API:
  1. token;
  2. `today_state`, as the double-punch guard on real data;
  3. `POST webclockin` (U1);
  4. re-read `summary` until the state flips (30 s);
  5. history.
- Port the behaviour tests from `tests/` that cover these, using a fake Keka (`axum` test server) and an injectable
  clock.
- **Exit:**
  - all ported behaviour tests pass;
  - one real `--punch out` on this machine lands and is confirmed by `summary`;
  - the shadow run is switched to real punches for one week, with the Python timers disabled and 1.0.24 kept for
    rollback.

### Phase 7 — CLI, watchdog and schedules

- `clap` CLI as in the contract.
- `--check`:
  - missing clock-out reminder (3 days back, once a day);
  - token and refresh health: refresh ahead of expiry;
  - sign-in health: refresh ahead of expiry; when it can't, a "Sign in to Keka" notification.
- Schedule writers:
  - systemd user units (`Persistent=true`, `enable-linger`) with a cron fallback;
  - launchd plists;
  - `schtasks`;
  - autostart: the same files and registry value as 1.0.24 (not `rune::login_item`, whose entry names differ and would
    break upgrade and rollback).
- Repairing missing schedules happens when the window starts, as in 1.0.24, not in `--check`.
- **Exit:** on each OS in CI, `install` writes jobs that call the binary with the contract flags. Re-running replaces
  them in place.

### Phase 8 — Phone server (on hold, 11 Dec: not a priority)

- **On hold.** 2.0 may cut over without the phone remote. Until this phase is done, the phone QR setting is hidden and
  `remote_token` is left untouched for a rollback to 1.0.24.

- `axum` on `0.0.0.0:${KEKA_REMOTE_PORT:-8377}`: the same routes, token, `kt` cookie and SSE ping every 15 s. It serves
  `ui/index.html` with the existing shim. Note: the phone page and the Rune window are two UIs to maintain.
- Keep the LAN or Tailscale address logic and the QR code (`qrcode` crate).
- Fix while porting:
  - compare the token in constant time;
  - set `HttpOnly` on the cookie;
  - apply the license decision (open decision 1) to the routes too.
- **Exit:** the existing `ui/index.html` works unchanged from a phone against the Rust server.

### Phase 9 — Rune desktop UI

- **Screens:**
  - license gate;
  - onboarding (tenant URL, "Sign in with Keka" button that opens the OAuth window, schedule);
  - main view: status hero, worked-time timer, Clock in/out/Refresh, next punch, device-pass days, week strip, stats,
    activity, update/off-day/failure banners;
  - settings: account, schedule, time off, pause, CSV export, updates (phone QR only once Phase 8 is done);
  - the setup panel while Chrome downloads.
- **App behaviour:** `App::single_instance`, `App::tray` (macOS menu bar and others), the frameless window controls.
  State is pushed from core over a channel.
- **Tests:** `App::headless_runtime` drives clicks and asserts on the element tree in `cargo test`. Each screen gets a
  `--snap` PNG check in CI.
- **Exit:** every screen has a headless test and a snapshot. A Linux run shows a real window, and the CPU fallback
  works without Vulkan.

### Phase 10 — Packaging and release

- Replace `release.yml` on this branch with a Rust build per OS:
  - AppImage built on ubuntu-22.04 (glibc 2.35);
  - DMG, signed and notarized when the secrets exist;
  - exe, signed when the secret exists;
  - `SHA256SUMS.txt`.
- Smoke test (all three OSes, empty temp home): `--version`, `--app-path`, `--machine-id`, `--check` exits 1. `--snap`
  needs Rune's `tooling` feature, which the shipped binary leaves out; `rust.yml` snaps every scene from the debug build.
  Real sign-in checks on Windows and macOS machines.
- **Names kept from 1.0** so 2.0 drops in place: `Auto-Keka-x86_64.AppImage`, `Auto-Keka-macos.dmg` → `Auto-Keka.app` whose
  executable is `Contents/MacOS/keka_ui` (1.0's macOS schedules call that path) with bundle id `Auto-Keka`,
  `Auto-Keka.exe`, `SHA256SUMS.txt`.
- **Tag guard:** `release.yml` refuses any tag but `v2.N.N-alpha.N` that equals `v` + the `Cargo.toml` version, and always
  publishes with `--prerelease`. A manual run (`gh workflow run release.yml --ref rust-rewrite`) builds the artifacts with
  no release, for VM tests.
- **Pre-release tags only: `v2.0.0-alpha.N`.** They publish as GitHub pre-releases, which 1.0.x's update check
  ignores. A plain `v2.0.0` would prompt every 1.0.x user.
- **Exit:** an alpha installs and runs on Linux, Windows and macOS. Its schedules punch through the API.

### Phase 11 — Cutover

- **Branch model (decided 12 Dec):** `main` keeps the 1.0 Python app for hotfixes and rollback. `rust-rewrite` is made
  Rust-only now (the clean-up below runs early, on this branch). After the 10-day shadow run, `rust-rewrite` becomes
  `main` and `v2.0.0` is released from it.

- Release `v2.0.0` from `main` after merging this branch.
- **Cutover criteria:**
  - the exits of Phases 0–7, 9 and 10 are met (Phase 8 is on hold and doesn't block cutover);
  - one week of real alpha punches on this machine with no miss;
  - Nishant's machine-locked key verifies on 2.0.
- **Clean-up:** a final commit removes everything in *Deleted at cutover*. CI then runs green with no Python.
- **Rollback:** reinstall the 1.0.24 AppImage at the same path. The schedules, `session.json` and the license keep
  working, because 2.0 kept the formats.

### Phase 12 — Monthly subscriptions (decided 12 Dec)

Sell monthly keys only to 2.0 installs: 1.0.24 never blocks a punch, so an expired monthly key there only locks the
window. The key format already carries the expiry (`x`) and plan (`p`); no format change.

- **Domain:** `verify_license_key` returns `Active(claims) / Expired(claims) / Invalid`. Signature and machine are
  checked first, so an expired key still says whose it was. New rows in the license vectors, signed with the throwaway
  key.
- **Punch path:** `run_punch` checks the key against the date it already fetches from Keka (`current_date`), not the
  local clock, so winding the clock back does nothing. Expired → `Skipped("subscription ended")`, a notification, no
  POST. Lifetime keys (`x = 0`) pass as today. Decision 6 settles a missing key.
- **Window:** a `License::Expired { holder, expired_on }` screen ("Your subscription ended on …, paste your renewal
  key") and an "Expires in N days" banner in the last 7 days. The window uses the local clock (it may be offline).
- **Seller tools:** commit `feat/license-manager` (decision 2). `renew` extends from the later of now and the old
  expiry, so renewing early loses no days. A `monthly` preset: `--days 31 --plan monthly`. Grace is minted in
  (expiry = paid-through date + 3 days); the app has no grace logic.
- **Renewal delivery (stage A):** by hand. On payment, Renew in the manager, send the key, the user pastes it.
- **Later (stage B, at about 20+ subscribers):** Razorpay Subscriptions (UPI Autopay) webhook mints the next key on a
  small server and the app fetches it. Not designed yet.
- **Known ceiling:** offline checks can be beaten by patching the binary. Accepted.
- **Exit:** an expired monthly key skips a scheduled punch (fake Keka) and shows the expired screen; a lifetime key and
  Nishant's machine-locked key still punch; an early renew keeps the remaining days.

## Deleted at cutover

Phase 11's last commit removes everything 2.0 no longer needs. The repo then holds the Rust workspace and
only the files listed under **Kept**. Git history keeps the rest, and 1.0.24 stays installable from its release.

| Group | Remove | Why |
| --- | --- | --- |
| Python app | `keka_*.py`, `license.py`, `requirements.txt`, `requirements-dev.txt`, `tests/` (Python), `__pycache__/`, `.pytest_cache/`, `.venv/` | Rewritten in `crates/` |
| Launchers and installers | `Auto-Keka.sh` / `.bat` / `.command`, `setup.sh`, `setup.ps1`, `bootstrap.py`, `bootstrap.ps1`, `scheduling/` | The binary installs and schedules itself (Phase 7) |
| Packaging | the 1.0-only parts of `packaging/` (Nuitka builds, native-window check, RPM), `build-rpm.sh` | 2.0's `release.yml` keeps `make_appimage.sh`, `make_dmg.sh`, `sign_macos.sh`, `sign_windows.ps1`, `smoke_test.sh`; `make_icon.py` (needs Pillow) is replaced by a committed `icon.png` |
| Swift client | `macos/`, `--serve`, `sidecar.json`, `Auto-Keka-macos-native.dmg` | Rune is native on macOS |
| CI | Python jobs in `.github/workflows/ci.yml` (tests, installer, `macos-client`), the Python and `macos-native` jobs in `release.yml`, `.github/scripts/smoke.py` | `rust.yml` and the Rust release job replace them |
| Fixture generators | `fixtures/gen_fixtures.py`, `fixtures/gen_schedule_fixtures.py` | They run 1.0.24's Python to record the expected data; the recorded fixtures stay |
| Plan | `RUST_PLAN.md` | Done; the 2.0 LLD records the design |
| `.gitignore` | Python, Nuitka and Swift entries | Nothing left to ignore |
| Local only (untracked) | `logs/`, old `Auto-Keka*.AppImage.bak` copies, Chromium builds in `…/Auto-Keka/ms-playwright` other than the one Chrome for Testing build 2.0 uses | Disk clean-up on this machine |

**Moved:** `ui/index.html` → `crates/auto-keka/web/index.html` (the phone page; `ui/` goes).

**Kept:** `crates/`, `fixtures/` (data), `Cargo.*`, `rust-toolchain.toml`, `rustfmt.toml`, `clippy.toml`,
`.gitattributes`, `.env.example` (same keys), `DESIGN.md` (UI tokens), `README.md` (rewritten for 2.0), `LLD/`, and
`tools/` (seller-only Python, with its own `tools/requirements.txt`).

**Not ours to touch:** `PRODUCT.md`, `.impeccable/`, `brag-output/` (untracked, outside the plan).

## Main crates

Latest stable on crates.io, 11 Dec 2026; Phase 1 fixes them in `Cargo.lock`. All MIT, Apache-2.0 or BSD-3-Clause.

| Crate | Version | In | For |
| --- | --- | --- | --- |
| `tokio` | 1.54.1 | app, infra, bin | async runtime |
| `reqwest` (`rustls-no-provider`, `system-proxy`) + `rustls` (`ring`) | 0.13.5 + 0.23.48 | infra | HTTPS to Keka and `/connect/token`; ring instead of aws-lc, so no C/NASM build |
| `serde`, `serde_json` | 1.0.230, 1.0.157 | domain, infra | types, files, wire DTOs |
| `thiserror` / `anyhow` | 2.0.21 / 1.0.105 | domain, app, infra / bin | typed errors / top-level context |
| `chromiumoxide`, `zip`, `futures` | 0.9.1, 9.9.0, 0.3.34 | infra | CDP sign-in (picked over `headless_chrome`: async on tokio); unpacking Chrome for Testing |
| `image` | 0.25.10 | infra | captcha preprocessing, only if the password fallback is built |
| `ed25519-dalek`, `sha2`, `base64` | 3.0.0, 0.11.3, 0.23.1 | domain | license verify, machine id hash |
| `windows-registry` | 0.101.0 | infra (Windows) | `MachineGuid` |
| `tempfile` | 3.27.0 | infra | atomic writes (also tests). No `fd-lock` / `dirs`: std's `File::try_lock` does the lock, and `dirs` ignores an `%APPDATA%` override |
| `chrono` | 0.4.46 | domain, app, infra | local time (tenant URLs use `reqwest::Url`) |
| `tracing`, `tracing-subscriber` | 0.1.44, 0.3.23 | app, infra, bin | logs; rotation is hand-written (1 MB × 3) |
| `notify-rust` | 4.19.0 | infra | notifications from timer runs |
| `clap` (derive) | 4.6.10 | bin | CLI |
| `axum`, `tokio-stream` | 0.8.9, 0.1.19 | bin | phone server, SSE (Phase 8, on hold) |
| `rand`, `subtle`, `qrcode` | 0.10.5, 2.6.1, 0.15.0 | bin | remote token, constant-time check, QR |
| `rune` | git `bf4d064` | bin | window, tray, single instance, headless UI tests |
| dev: `wiremock` | 0.6.5 | tests | fake Keka (CLI exit codes use std `Command`) |

Toolchain: Rust 1.99.1, edition 2024 (Rune's pin). `tesseract` is no longer needed unless the password fallback is built.

## Risks

| Risk                                                         | Mitigation                                                                                                                                                  |
| ------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Keka changes the private API                                 | Typed "unexpected shape" error, which falls back to a browser sign-in-and-read for state. The shadow log flags drift. A doctor check runs against `summary` |
| Refresh token dies while nobody is at the machine (vacation, revoked) | A run refreshes when 10 min or less are left on the 24 h access token, so on working days the refresh token is used about daily and is idle at most over a weekend or holiday. When it does die: notification, exit 2, one sign-in from the window. The shadow run measures the real lifetime; decision 5 adds the password fallback if needed |
| 1.0.24's window lets Keka's page rotate the refresh token without saving it (its status check loads the page and never writes `session.json`), so the file holds a used token | Alpha week: quit the 1.0.24 app and turn off its autostart (its status check loads the page every 15 min), make sure the `keka-punch-*` schedules run the 2.0 binary, and never run `keka_setup.py`. In code: any 400/401 from `/connect/token`, an unparseable 200, or a failed save after a refresh maps to `NeedsSignIn` (exit 2, one sign-in), never to a retry loop |
| Refresh token rotation conflicts with 1.0.x or two processes | One writer under `session.lock`. The shadow mode never refreshes                                                                                            |
| Rune is pre-release and pinned                               | One SHA, bumped deliberately with `rune check`. only `auto-keka` depends on it, so the punch path is unaffected by UI breakage                            |
| `machine_id` drift breaks sold keys                          | Per-OS fixture tests in CI. Cutover requires a real machine-locked key to verify                                                                            |
| Linux GPU                                                    | Rune's CPU fallback. CI snapshots run headless                                                                                                              |
| Windows CI can't run the sign-in **harness** tests (the fake-Keka sign-in and the close-window test time out there; the same Chrome passes the pinned sign-in test) | That step doesn't block CI on Windows only; the pinned sign-in test still gates all three OSes. Next: run the two tests on the `keka-win` VM and debug interactively; the real-window close on Windows is checked by hand before cutover |
| Users get 2.0 too early                                      | Only `-alpha` pre-release tags until cutover                                                                                                                |

## Progress

- [ ] Phase 0 — Spikes (U2 and CDP done; U3 needs the clocked-in sample; U1 capture Mon 14 Dec ~10:40, tool dry-run tested)
- [x] Phase 1 — Scaffold and fixtures (CI green on 3 OSes)
- [x] Phase 2 — Data layer and license (CI green on 3 OSes, machine-id parity on each)
- [ ] Phase 3 — API read path and shadow run (code done locally; shadow timers installed 11 Dec, 10-day run starts Mon 14 Dec)
- [ ] Phase 4 — Auth (done locally; real refresh 11 Dec 22:39: rotated, 24 h, 1.0.24 still signs in)
- [ ] Phase 5 — Browser sign-in (done locally; real sign-in 11 Dec: tokens + expires_at captured, summary 200, refresh rotated, 1.0.24 loads the page; second sign-in method still to try)
- [ ] Phase 6 — Punch engine (code done locally; real punch blocked until the U1 capture on Mon 14 Dec)
- [ ] Phase 7 — CLI, watchdog, schedules (code done locally; jobs match 1.0.24 byte for byte; real install tested on the VMs in Phase 10)
- [ ] Phase 8 — Phone server (on hold)
- [ ] Phase 9 — Rune UI (built and merged 12 Dec; real window check with the user pending)
- [ ] Phase 10 — Packaging and release (artifacts build on 3 OSes; release AppImage and exe pass the smoke test on the clean
  Ubuntu 26.04 and Windows 11 VMs, 12 Dec; schedule install from the window and macOS install still to check; no tag yet)
- [ ] Phase 11 — Cutover (clean-up done early on rust-rewrite, 12 Dec: Rust-only; merge to main and v2.0.0 after the shadow run and alpha week)
- [ ] Phase 12 — Monthly subscriptions (planned 12 Dec: expired keys block punches, renewals reissued by hand)
