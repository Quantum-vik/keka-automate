"""
Keka automation — shared logic.

Design (works around Keka's captcha + 2FA):

  1. keka_setup.py  → run ONCE interactively. Does captcha login, you enter the
     OTP once, then the authenticated session is saved to session.json. Keka
     also drops a "TwoFactorRememberMe" cookie good for ~14 days.

  2. keka_punch_in.py / keka_punch_out.py → run by cron. They load session.json
     and click punch. If the session has expired, they AUTO-RELOGIN with
     password + OCR-captcha only (no OTP, thanks to the remember-device cookie)
     and re-save the session. Only when the remember-device cookie itself
     expires (~14 days) do they exit(1) asking you to re-run keka_setup.py.
"""

import os
import sys
import glob
import json
import time
import shutil
import base64
import logging
import tempfile
import threading
import shlex
import subprocess
from datetime import datetime, timedelta
from io import BytesIO

from PIL import Image
import pytesseract


# ── Where Playwright keeps its browsers ───────────────────────────────────────
# MUST be settled before playwright is imported. In the compiled build Nuitka's
# playwright plugin repoints the browser cache at the bundled onefile directory,
# which ships no browsers AND is re-created under a new name on every launch. So
# the app never sees the Chromium it already downloaded, and a download it does
# make is thrown away with the temp dir — the "Setting up — downloading browser"
# panel then reappears on every start, forever.
#
# Pin it to a per-user folder that ONLY Auto-Keka uses, so a download happens
# once and is found again next launch. Not Playwright's shared cache
# (~/.cache/ms-playwright etc.): any other tool's `playwright install` garbage-
# collects builds there that no live Playwright install still claims, and ours
# (in a vanished onefile temp dir) never does — so our Chromium got deleted and
# the next punch died with "Executable doesn't exist". Windows uses LOCALAPPDATA
# so ~150 MB doesn't roam. An explicit PLAYWRIGHT_BROWSERS_PATH still wins.
def _default_browsers_dir():
    home = os.path.expanduser("~")
    if sys.platform == "darwin":
        base = os.path.join(home, "Library", "Application Support")
    elif sys.platform.startswith("win"):
        base = os.environ.get("LOCALAPPDATA") or os.path.join(home, "AppData", "Local")
    else:
        base = os.environ.get("XDG_DATA_HOME") or os.path.join(home, ".local", "share")
    return os.path.join(base, "Auto-Keka", "ms-playwright")


os.environ.setdefault("PLAYWRIGHT_BROWSERS_PATH", _default_browsers_dir())

from playwright.sync_api import sync_playwright, Error as PlaywrightError   # noqa: E402  (must follow the pin above)

# ── tesseract discovery (cross-platform) ──────────────────────────────────────
# Prefer whatever is on PATH; otherwise probe the standard per-OS install dirs.
# Needed because schedulers (launchd/cron/Task Scheduler) run with a minimal PATH.
def _find_tesseract():
    onpath = shutil.which("tesseract")
    if onpath:
        return onpath
    candidates = [
        "/opt/homebrew/bin/tesseract", "/usr/local/bin/tesseract",   # macOS
        "/usr/bin/tesseract",                                        # Linux
        r"C:\Program Files\Tesseract-OCR\tesseract.exe",             # Windows
        r"C:\Program Files (x86)\Tesseract-OCR\tesseract.exe",
    ]
    for c in candidates:
        if os.path.exists(c):
            return c
    return None

_tess = _find_tesseract()
if _tess:
    pytesseract.pytesseract.tesseract_cmd = _tess

# ── Config ────────────────────────────────────────────────────────────────────
SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))

# Single source of truth for the app version. release.yml reads THIS for the
# Nuitka product-version, and the in-app update check compares it against the
# latest GitHub release tag — so bumping this one line is what a release needs.
APP_VERSION = "1.0.23"
GITHUB_REPO = "Quantum-vik/keka-automate"

# True when running as a Nuitka-compiled binary (no source tree, no venv).
# Frozen mode dispatches punches through `<binary> --punch` and installs the
# schedule natively instead of via the repo's shell scripts.
FROZEN = "__compiled__" in globals()


def _resolve_app_executable(frozen, compiled, argv0, executable, windows=None, appimage=None):
    """The file to launch this app again with (schedules, autostart, the punch
    buttons).

    Compiled builds must NOT use sys.executable: Nuitka sets it to
    '<binary dir>/python', a file that doesn't exist — and in a onefile build
    that dir is the temp extraction folder, deleted when the app exits. Every
    schedule written with it silently never ran. The real launcher is what the
    user started: Nuitka's __compiled__.original_argv0 for onefile, else argv[0].
    Candidates inside the extraction dir are rejected; source runs keep the
    interpreter. Inside an AppImage everything above lives in a mount that
    vanishes on exit, so the .AppImage file itself ($APPIMAGE) wins."""
    if not frozen:
        return executable
    if appimage and os.path.isfile(appimage):
        return os.path.abspath(appimage)
    if windows is None:
        windows = sys.platform.startswith("win")
    extract_dir = os.path.dirname(os.path.abspath(executable)) if getattr(compiled, "onefile", False) else None
    containing = getattr(compiled, "containing_dir", None)
    candidates = []
    for raw in (getattr(compiled, "original_argv0", None), argv0):
        if not raw:
            continue
        name = os.path.basename(raw)
        # The launcher's own dir (Nuitka knows it) beats any lookup.
        if containing:
            candidates.append(os.path.join(containing, name))
            if windows and not name.lower().endswith(".exe"):
                candidates.append(os.path.join(containing, name + ".exe"))
        if os.sep in raw or (os.altsep and os.altsep in raw):
            candidates.append(raw)
        elif not windows:
            # POSIX only: Windows' which() searches the current dir first and
            # would happily return e.g. a stray Auto-Keka.bat.
            candidates.append(shutil.which(raw))
    for c in candidates:
        if not c:
            continue
        c = os.path.abspath(c)
        if os.path.isfile(c) and not (extract_dir and os.path.dirname(c) == extract_dir):
            return c
    return executable


APP_EXECUTABLE = _resolve_app_executable(
    FROZEN, globals().get("__compiled__"), sys.argv[0] if sys.argv else "", sys.executable,
    appimage=os.environ.get("APPIMAGE"))


def _app_data_dir():
    """A STABLE per-user folder for our data (.env, session, license, logs).

    Crucial for the compiled one-file build: Nuitka unpacks the binary to a
    throwaway temp dir each launch, so anything stored next to the code would be
    lost between runs. A proper OS app-data folder persists.
    """
    home = os.path.expanduser("~")
    if sys.platform == "darwin":
        base = os.path.join(home, "Library", "Application Support")
    elif sys.platform.startswith("win"):
        base = os.environ.get("APPDATA") or os.path.join(home, "AppData", "Roaming")
    else:
        base = os.environ.get("XDG_DATA_HOME") or os.path.join(home, ".local", "share")
    d = os.path.join(base, "Auto-Keka")
    os.makedirs(d, exist_ok=True)
    return d


DATA_DIR     = _app_data_dir()
SESSION_FILE = os.path.join(DATA_DIR, "session.json")
SESSION_LOCK_FILE = os.path.join(DATA_DIR, "session.lock")
TIMEOFF_FILE = os.path.join(DATA_DIR, "timeoff.json")
PAUSE_FILE   = os.path.join(DATA_DIR, "paused.flag")
ENV_FILE     = os.path.join(DATA_DIR, ".env")
LOG_DIR      = os.path.join(DATA_DIR, "logs")
os.makedirs(LOG_DIR, exist_ok=True)


def _migrate_legacy():
    """One-time move of files from the old 'next to the code' layout into
    DATA_DIR, so existing users (and their running scheduler) keep working."""
    for name, dest in ((".env", ENV_FILE), ("session.json", SESSION_FILE),
                       ("license.key", os.path.join(DATA_DIR, "license.key"))):
        legacy = os.path.join(SCRIPT_DIR, name)
        if os.path.exists(legacy) and not os.path.exists(dest):
            try:
                shutil.copy2(legacy, dest)
                os.chmod(dest, 0o600)
            except OSError:
                pass


_migrate_legacy()


def log_path(name):
    return os.path.join(LOG_DIR, name)

# Transient screenshots go to the OS temp dir (they're auto-cleaned each run).
TMP_DIR = tempfile.gettempdir()
def tmp_path(name):
    return os.path.join(TMP_DIR, name)


# ── App-wide step log ─────────────────────────────────────────────────────────
# One always-on, rotating log of every meaningful step, written to
# logs/auto-keka.log, so any run (GUI, schedule, punch) leaves a trail we can
# read back when debugging. It uses its OWN named logger with propagate=False so
# it survives get_logger()'s basicConfig(force=True) reconfigurations below.
import logging.handlers   # noqa: E402  (kept next to the logger it configures)

APP_LOG_FILE = log_path("auto-keka.log")
_app_logger = logging.getLogger("auto-keka")
_app_logger.setLevel(logging.DEBUG)
_app_logger.propagate = False
if not _app_logger.handlers:
    try:
        _fh = logging.handlers.RotatingFileHandler(
            APP_LOG_FILE, maxBytes=1_000_000, backupCount=3, encoding="utf-8")
        _fh.setFormatter(logging.Formatter(
            "%(asctime)s  %(levelname)-7s  %(message)s"))
        _app_logger.addHandler(_fh)
    except OSError:
        pass                       # read-only home / odd sandbox — logging is best-effort
    if getattr(sys, "stdout", None) and sys.stdout.isatty():
        _sh = logging.StreamHandler(sys.stdout)
        _sh.setFormatter(logging.Formatter("%(asctime)s  %(levelname)-7s  %(message)s"))
        _app_logger.addHandler(_sh)


def log_step(msg, *args, level=logging.INFO, exc_info=False):
    """Record one app step to logs/auto-keka.log (debugging aid for every flow).

    Usage mirrors logging: log_step("did %s in %ss", name, secs). Never raises —
    logging must not be able to break the app.
    """
    try:
        _app_logger.log(level, msg, *args, exc_info=exc_info)
    except Exception:
        pass


def _load_env():
    """Parse DATA_DIR/.env (KEY=VALUE lines) into a dict. Real env vars win."""
    values = {}
    env_path = ENV_FILE
    if os.path.exists(env_path):
        # utf-8-sig transparently strips a UTF-8 BOM (Windows editors/PowerShell
        # add one), which would otherwise corrupt the first key name.
        with open(env_path, encoding="utf-8-sig") as f:
            for line in f:
                line = line.strip()
                if not line or line.startswith("#") or "=" not in line:
                    continue
                k, v = line.split("=", 1)
                values[k.strip()] = v.strip().strip('"').strip("'")
    return values


def _apply_env(values):
    """Set the module-level config from a parsed .env dict + real env vars."""
    global BASE_URL, TENANT_HOST, ATTENDANCE_URL, EMAIL, PASSWORD, IN_TIME, OUT_TIME
    BASE_URL = os.environ.get("KEKA_BASE_URL") or values.get("KEKA_BASE_URL") or "https://<company-name>.keka.com"
    TENANT_HOST = BASE_URL.split("://")[-1].split("/")[0]
    ATTENDANCE_URL = f"{BASE_URL}/#/me/attendance/logs"
    EMAIL = os.environ.get("KEKA_EMAIL") or values.get("KEKA_EMAIL") or ""
    PASSWORD = os.environ.get("KEKA_PASSWORD") or values.get("KEKA_PASSWORD") or ""
    IN_TIME = values.get("KEKA_IN_TIME", "09:00")
    OUT_TIME = values.get("KEKA_OUT_TIME", "18:00")


_env = _load_env()
_apply_env(_env)


def reload_config():
    """Re-read .env into the module globals (call after the GUI edits it)."""
    global _env
    _env = _load_env()
    _apply_env(_env)


def update_env(updates):
    """Merge {KEY: value} into .env (create if missing), keep other keys, 0600."""
    current = _load_env()
    for k, v in updates.items():
        if v is not None:
            current[str(k)] = str(v)
    env_path = ENV_FILE
    tmp_path = env_path + ".tmp"
    lines = ["# Keka credentials + settings. Private — keep chmod 600."]
    lines += [f"{k}={v}" for k, v in current.items()]
    with open(tmp_path, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    try:
        os.chmod(tmp_path, 0o600)
    except OSError:
        pass
    os.replace(tmp_path, env_path)
    reload_config()
# ─────────────────────────────────────────────────────────────────────────────


# ── Dependency readiness (for the self-bootstrapping app) ─────────────────────
# The app opens as soon as the LIGHT deps (pip packages) exist, then installs
# the HEAVY deps (Chromium + tesseract) in the background. These helpers let the
# UI know whether the heavy deps are present yet.
def _playwright_browsers_dir():
    override = os.environ.get("PLAYWRIGHT_BROWSERS_PATH")
    if override and override != "0":
        return override
    return _default_browsers_dir()


_chromium_path = None   # from the first good probe; re-checked with a cheap exists()


def chromium_installed():
    """True if the EXACT Chromium build this Playwright version needs exists.
    Merely finding a chromium-* folder is not enough — after a playwright
    upgrade a stale build lingers there while launches fail with
    'Executable doesn't exist'. Ask Playwright for the real executable path,
    once; later calls just check that path still exists (it can be deleted
    mid-run, e.g. by another tool's Playwright cache cleanup)."""
    global _chromium_path
    cached = _chromium_path      # read once: install_chromium may reset it from another thread
    if cached:
        return os.path.exists(cached)
    log_step("chromium_installed: probing Playwright driver…", level=logging.DEBUG)
    try:
        with sync_playwright() as p:
            exe = p.chromium.executable_path
            if os.path.exists(exe):
                _chromium_path = exe
            # executable_path is local, so without a protocol round-trip we'd
            # close while Playwright's own init call is still in flight; its
            # cancellation prints "Task was destroyed but it is pending!" and
            # "Future exception was never retrieved … TargetClosedError".
            try:
                p.request.new_context().dispose()
            except Exception:
                pass
    except Exception:
        d = _playwright_browsers_dir()   # driver unavailable — fall back to a dir probe
        if os.path.isdir(d):
            _chromium_path = next((os.path.join(d, n) for n in os.listdir(d)
                                   if n.startswith(("chromium-", "chromium_headless_shell-"))), None)
    log_step("chromium_installed: %s", _chromium_path, level=logging.DEBUG)
    return bool(_chromium_path)


def deps_ready():
    """True when the heavy deps (Chromium + tesseract OCR) are both present."""
    tess = bool(_find_tesseract())
    ready = tess and chromium_installed()
    if not ready:
        log_step("deps_ready: not ready (tesseract=%s, chromium=%s)",
                 tess, ready if tess else "unchecked", level=logging.DEBUG)
    return ready


def install_chromium():
    """Download Playwright's Chromium into PLAYWRIGHT_BROWSERS_PATH by driving
    the bundled node driver CLI directly — works in the compiled build (no venv
    for 'python -m playwright install') and from source alike. Blocking (can
    take minutes) → bool."""
    global _chromium_path
    try:
        from playwright._impl._driver import compute_driver_executable, get_driver_env
        driver = compute_driver_executable()
        cmd = list(driver) if isinstance(driver, (tuple, list)) else [str(driver)]
        r = subprocess.run(cmd + ["install", "chromium"], env=get_driver_env(),
                           capture_output=True, text=True, timeout=1800)
        return r.returncode == 0
    except Exception:
        return False
    finally:
        _chromium_path = None        # force a re-probe after the download


_MISSING_EXE = "Executable doesn't exist"


def launch_chromium(p, **kw):
    """p.chromium.launch(**kw), reinstalling Chromium and retrying ONCE if its
    build is gone (see _default_browsers_dir for how it can vanish)."""
    try:
        return p.chromium.launch(**kw)
    except PlaywrightError as e:
        if _MISSING_EXE not in str(e):
            raise
        log_step("launch_chromium: %s — reinstalling Chromium",
                 str(e).splitlines()[0], level=logging.WARNING)
    if not install_chromium():
        raise PlaywrightError(f"Chromium is missing ({_MISSING_EXE}) and reinstalling it failed")
    return p.chromium.launch(**kw)


# ── First-run onboarding flag ─────────────────────────────────────────────────
def is_onboarded():
    return _load_env().get("KEKA_ONBOARDED", "") == "1"


def mark_onboarded():
    update_env({"KEKA_ONBOARDED": "1"})


# ── Auto-open at login (cross-platform) ───────────────────────────────────────
def _venv_python(windowless=False):
    """Path to the repo's venv interpreter (falls back to the current one)."""
    if sys.platform.startswith("win"):
        scripts = os.path.join(SCRIPT_DIR, ".venv", "Scripts")
        if windowless:
            pw = os.path.join(scripts, "pythonw.exe")
            if os.path.exists(pw):
                return pw
        p = os.path.join(scripts, "python.exe")
        return p if os.path.exists(p) else sys.executable
    p = os.path.join(SCRIPT_DIR, ".venv", "bin", "python")
    return p if os.path.exists(p) else sys.executable


def macos_app_bundle():
    """Path to an installed Auto-Keka.app, or None. Preferring the bundle for
    launches gives the process a real Dock identity (name + icon) instead of
    showing as 'python3.13'."""
    for p in ("/Applications/Auto-Keka.app",
              os.path.expanduser("~/Applications/Auto-Keka.app"),
              os.path.join(SCRIPT_DIR, "Auto-Keka.app")):
        if os.path.isdir(p):
            return p
    return None


def install_autostart():
    """Launch the Auto-Keka window automatically at login. Best-effort → bool."""
    ui = os.path.join(SCRIPT_DIR, "keka_ui.py")
    try:
        if sys.platform == "darwin":
            app = macos_app_bundle()
            if FROZEN and ".app/" in APP_EXECUTABLE:
                app = APP_EXECUTABLE.split(".app/", 1)[0] + ".app"
            if app:
                # Launch through LaunchServices so the Dock shows the app
                # bundle's name and icon, not the python interpreter's.
                prog = ('<string>/usr/bin/open</string>'
                        f'<string>-a</string><string>{app}</string>')
            elif FROZEN:
                prog = f'<string>{APP_EXECUTABLE}</string>'
            else:
                prog = f'<string>{_venv_python()}</string><string>{ui}</string>'
            la = os.path.expanduser("~/Library/LaunchAgents")
            os.makedirs(la, exist_ok=True)
            plist = os.path.join(la, "com.keka.app.plist")
            with open(plist, "w", encoding="utf-8") as f:
                f.write(
                    '<?xml version="1.0" encoding="UTF-8"?>\n'
                    '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" '
                    '"http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n'
                    '<plist version="1.0"><dict>\n'
                    '  <key>Label</key><string>com.keka.app</string>\n'
                    f'  <key>ProgramArguments</key><array>{prog}</array>\n'
                    '  <key>RunAtLoad</key><true/>\n'
                    '  <key>ProcessType</key><string>Interactive</string>\n'
                    '</dict></plist>\n'
                )
            subprocess.run(["launchctl", "unload", plist], capture_output=True)
            subprocess.run(["launchctl", "load", plist], capture_output=True)
            return True
        if sys.platform.startswith("linux"):
            cmd = f'"{APP_EXECUTABLE}"' if FROZEN else f"{_venv_python()} {ui}"
            ad = os.path.expanduser("~/.config/autostart")
            os.makedirs(ad, exist_ok=True)
            with open(os.path.join(ad, "auto-keka.desktop"), "w", encoding="utf-8") as f:
                f.write(
                    "[Desktop Entry]\nType=Application\nName=Auto-Keka\n"
                    f"Exec={cmd}\nX-GNOME-Autostart-enabled=true\nTerminal=false\n"
                )
            return True
        if sys.platform.startswith("win"):
            import winreg
            val = (f'"{APP_EXECUTABLE}"' if FROZEN
                   else f'"{_venv_python(windowless=True)}" "{ui}"')
            key = winreg.OpenKey(winreg.HKEY_CURRENT_USER,
                                 r"Software\Microsoft\Windows\CurrentVersion\Run",
                                 0, winreg.KEY_SET_VALUE)
            winreg.SetValueEx(key, "AutoKeka", 0, winreg.REG_SZ, val)
            winreg.CloseKey(key)
            return True
    except Exception:
        return False
    return False


def remove_autostart():
    """Undo install_autostart(). Best-effort → bool."""
    try:
        if sys.platform == "darwin":
            plist = os.path.expanduser("~/Library/LaunchAgents/com.keka.app.plist")
            subprocess.run(["launchctl", "unload", plist], capture_output=True)
            if os.path.exists(plist):
                os.remove(plist)
            return True
        if sys.platform.startswith("linux"):
            f = os.path.expanduser("~/.config/autostart/auto-keka.desktop")
            if os.path.exists(f):
                os.remove(f)
            return True
        if sys.platform.startswith("win"):
            import winreg
            key = winreg.OpenKey(winreg.HKEY_CURRENT_USER,
                                 r"Software\Microsoft\Windows\CurrentVersion\Run",
                                 0, winreg.KEY_SET_VALUE)
            try:
                winreg.DeleteValue(key, "AutoKeka")
            except FileNotFoundError:
                pass
            winreg.CloseKey(key)
            return True
    except Exception:
        return False
    return False
def _parse_hhmm(s, dh, dm):
    try:
        h, m = str(s).strip().split(":")
        return int(h), int(m)
    except (ValueError, AttributeError):
        return dh, dm


# ── Linux scheduler: systemd user timers (catch up on wake), cron fallback ────
SYSTEMD_UNITS = ("keka-punch-in", "keka-punch-out", "keka-check")


def _systemd_user_dir():
    base = os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config")
    return os.path.join(base, "systemd", "user")


def _systemd_user_available():
    """Can we manage user timers? KEKA_SCHEDULER=cron forces the cron path."""
    if os.environ.get("KEKA_SCHEDULER", "").lower() == "cron":
        return False
    try:
        return subprocess.run(["systemctl", "--user", "show-environment"],
                              capture_output=True, timeout=15).returncode == 0
    except (OSError, subprocess.SubprocessError):
        return False


def _systemd_exec_arg(arg):
    """Quote one ExecStart= argument: systemd expands % specifiers and $VARS."""
    arg = str(arg).replace("\\", "\\\\").replace('"', '\\"')
    return '"' + arg.replace("%", "%%").replace("$", "$$") + '"'


def _linux_jobs(in_cmd, out_cmd, check_cmd, ih, im, oh, om):
    jobs = [("keka-punch-in", "Auto-Keka clock-in", in_cmd, f"Mon..Fri {ih:02d}:{im:02d}"),
            ("keka-punch-out", "Auto-Keka clock-out", out_cmd, f"Mon..Fri {oh:02d}:{om:02d}")]
    if check_cmd:
        # Every 6h, not once daily: one slot is too easy to sleep through, and
        # the check is silent unless the device pass is near expiry.
        jobs.append(("keka-check", "Auto-Keka sign-in watchdog", check_cmd, "*-*-* 00/6:00"))
    return jobs


def _strip_keka_cron_lines():
    """Remove our jobs from the crontab (leaving everyone else's). → bool ok."""
    cur = subprocess.run(["crontab", "-l"], capture_output=True, text=True)
    lines = (cur.stdout or "").splitlines() if cur.returncode == 0 else []
    keep = [l for l in lines if not _is_keka_cron_line(l)]
    if keep == lines:
        return True
    r = subprocess.run(["crontab", "-"], input="".join(l + "\n" for l in keep),
                       capture_output=True, text=True)
    return r.returncode == 0


def _is_keka_cron_line(line):
    # Source installs run keka_*.py; the compiled app runs `<binary> --punch in|out`.
    return any(k in line for k in ("keka_punch", "keka_check", "--punch in", "--punch out",
                                   "--check"))


def install_schedule_linux(in_cmd, out_cmd, check_cmd=None, in_time="09:00",
                           out_time="18:00", log_file=None):
    """Install the Mon–Fri punch schedule. → {"ok", "method", "linger"}.

    Prefers systemd user timers: a calendar timer that elapses while the laptop
    sleeps fires on wake, and Persistent=true catches up runs missed while it was
    off or logged out — cron silently drops both. Commands carry --scheduled so
    run_punch only catches up inside the same-day window. Falls back to cron
    (on-time only) where there's no systemd user manager."""
    ih, im = _parse_hhmm(in_time, 9, 0)
    oh, om = _parse_hhmm(out_time, 18, 0)
    log_file = log_file or log_path("cron.log")
    os.makedirs(os.path.dirname(log_file), exist_ok=True)
    jobs = _linux_jobs(in_cmd, out_cmd, check_cmd, ih, im, oh, om)

    if not _systemd_user_available():
        cur = subprocess.run(["crontab", "-l"], capture_output=True, text=True)
        lines = (cur.stdout or "").splitlines() if cur.returncode == 0 else []
        keep = [l for l in lines if not _is_keka_cron_line(l)]
        uid = os.getuid()
        gui_env = {"DISPLAY": os.environ.get("DISPLAY"),
                   "WAYLAND_DISPLAY": os.environ.get("WAYLAND_DISPLAY"),
                   "XDG_RUNTIME_DIR": os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{uid}",
                   "DBUS_SESSION_BUS_ADDRESS": os.environ.get("DBUS_SESSION_BUS_ADDRESS")
                   or f"unix:path=/run/user/{uid}/bus"}
        gui = "".join(f"{k}={shlex.quote(v)} " for k, v in gui_env.items() if v)
        cal = {"keka-punch-in": f"{im} {ih} * * 1-5", "keka-punch-out": f"{om} {oh} * * 1-5",
               "keka-check": "0 */6 * * *"}
        # Every job gets the GUI env: the watchdog may open a window, and a punch
        # needs the display/D-Bus for its failure pop-up (notify-send).
        for name, _desc, cmd, _oncal in jobs:
            keep.append(f"{cal[name]} {gui}{shlex.join(cmd)} >> {shlex.quote(log_file)} 2>&1")
        r = subprocess.run(["crontab", "-"], input="".join(l + "\n" for l in keep),
                           capture_output=True, text=True)
        return {"ok": r.returncode == 0, "method": "cron", "linger": None}

    unit_dir = _systemd_user_dir()
    os.makedirs(unit_dir, exist_ok=True)
    out_path = log_file.replace("%", "%%")
    header = "# Written by Auto-Keka — re-apply the schedule from the app instead of editing.\n"
    for name, desc, cmd, oncal in jobs:
        with open(os.path.join(unit_dir, f"{name}.service"), "w", encoding="utf-8") as f:
            f.write(header + f"[Unit]\nDescription={desc}\n\n[Service]\nType=oneshot\n"
                    f"ExecStart={' '.join(_systemd_exec_arg(a) for a in cmd)}\n"
                    f"StandardOutput=append:{out_path}\nStandardError=append:{out_path}\n")
        with open(os.path.join(unit_dir, f"{name}.timer"), "w", encoding="utf-8") as f:
            f.write(header + f"[Unit]\nDescription={desc} schedule\n\n[Timer]\n"
                    f"OnCalendar={oncal}\nPersistent=true\nAccuracySec=1s\n\n"
                    "[Install]\nWantedBy=timers.target\n")

    def sctl(*args):
        return subprocess.run(["systemctl", "--user", *args], capture_output=True, text=True).returncode == 0

    timers = [f"{name}.timer" for name, *_ in jobs]
    ok = sctl("daemon-reload") and sctl("enable", *timers) and sctl("restart", *timers)
    # Cron would double-punch alongside the timers (harmless, but noisy) — drop it.
    ok = _strip_keka_cron_lines() and ok

    # Without lingering the user manager (and its timers) stops at logout;
    # cron ran regardless, so keep that. Persistent= still catches up at login.
    linger = None
    try:
        user = os.environ.get("USER") or os.environ.get("LOGNAME") or ""
        q = subprocess.run(["loginctl", "show-user", user, "-p", "Linger", "--value"],
                           capture_output=True, text=True, timeout=15)
        linger = q.stdout.strip() == "yes" or subprocess.run(
            ["loginctl", "enable-linger", user], capture_output=True, timeout=30).returncode == 0
    except (OSError, subprocess.SubprocessError):
        linger = False
    return {"ok": ok, "method": "systemd", "linger": linger}


def linux_schedule_method():
    """'systemd' / 'cron' if the punch schedule is installed, else None."""
    try:
        r = subprocess.run(["systemctl", "--user", "is-enabled", "keka-punch-in.timer"],
                           capture_output=True, text=True, timeout=15)
        if r.stdout.strip() == "enabled":
            return "systemd"
    except (OSError, subprocess.SubprocessError):
        pass
    try:
        r = subprocess.run(["crontab", "-l"], capture_output=True, text=True, timeout=15)
        if any(("keka_punch_in.py" in l or "--punch in" in l) for l in (r.stdout or "").splitlines()):
            return "cron"
    except (OSError, subprocess.SubprocessError):
        pass
    return None



def linger_warning():
    """A copy-pasteable hint when systemd timers would die at logout, else None.

    install_schedule_linux() already tries `loginctl enable-linger`, but that can
    fail with nothing able to prompt for authorisation (polkit, no terminal) —
    and it failed silently, so the user believed the schedule was set while the
    timers would never fire once they logged out. cron needs no hint: it runs
    regardless of login state.
    """
    if not sys.platform.startswith("linux"):
        return None
    if linux_schedule_method() != "systemd":
        return None
    user = os.environ.get("USER") or os.environ.get("LOGNAME") or ""
    if not user:
        return None
    try:
        q = subprocess.run(["loginctl", "show-user", user, "-p", "Linger", "--value"],
                           capture_output=True, text=True, timeout=15)
    except (OSError, subprocess.SubprocessError):
        return None                      # no loginctl — not a systemd box after all
    if q.stdout.strip() == "yes":
        return None
    return ("Timers only run while you're logged in. To punch even when logged "
            "out, run this once:\n    loginctl enable-linger " + user)

def install_schedule_native(in_time="09:00", out_time="18:00"):
    """FROZEN-mode scheduler: register Mon-Fri punch jobs that invoke THIS
    binary with --punch, plus the every-6h reauth watchdog (--check). The shell
    installers assume a source checkout + venv, which a compiled distribution
    doesn't have. Best-effort → bool."""
    exe = APP_EXECUTABLE
    ih, im = _parse_hhmm(in_time, 9, 0)
    oh, om = _parse_hhmm(out_time, 18, 0)
    try:
        if sys.platform == "darwin":
            la = os.path.expanduser("~/Library/LaunchAgents")
            os.makedirs(la, exist_ok=True)
            uid = os.getuid()

            def weekdays(h, m):
                return "<array>" + "".join(
                    f"<dict><key>Weekday</key><integer>{d}</integer>"
                    f"<key>Hour</key><integer>{h}</integer>"
                    f"<key>Minute</key><integer>{m}</integer></dict>" for d in range(1, 6)) + "</array>"

            # StartInterval fires every 6h of uptime and RunAtLoad covers login —
            # a calendar slot alone is easy to sleep through (see install_macos.sh).
            jobs = (("com.keka.punchin", ["--punch", "in", "--scheduled"], "keka_punch_in.log",
                     f"<key>StartCalendarInterval</key>{weekdays(ih, im)}"),
                    ("com.keka.punchout", ["--punch", "out", "--scheduled"], "keka_punch_out.log",
                     f"<key>StartCalendarInterval</key>{weekdays(oh, om)}"),
                    ("com.keka.reauth", ["--check"], "keka_reauth.log",
                     "<key>StartInterval</key><integer>21600</integer><key>RunAtLoad</key><true/>"))
            for label, args, logname, when in jobs:
                argv = "".join(f"<string>{a}</string>" for a in [exe, *args])
                plist = os.path.join(la, f"{label}.plist")
                with open(plist, "w", encoding="utf-8") as f:
                    f.write(
                        '<?xml version="1.0" encoding="UTF-8"?>\n'
                        '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" '
                        '"http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n'
                        '<plist version="1.0"><dict>\n'
                        f'  <key>Label</key><string>{label}</string>\n'
                        f'  <key>ProgramArguments</key><array>{argv}</array>\n'
                        f'  {when}\n'
                        f'  <key>StandardOutPath</key><string>{log_path(logname)}</string>\n'
                        f'  <key>StandardErrorPath</key><string>{log_path(logname)}</string>\n'
                        '</dict></plist>\n')
                subprocess.run(["launchctl", "bootout", f"gui/{uid}/{label}"],
                               capture_output=True)
                subprocess.run(["launchctl", "bootstrap", f"gui/{uid}", plist],
                               capture_output=True)
            return True
        if sys.platform.startswith("linux"):
            return install_schedule_linux([exe, "--punch", "in", "--scheduled"],
                                          [exe, "--punch", "out", "--scheduled"],
                                          [exe, "--check"],
                                          in_time=in_time, out_time=out_time)["ok"]
        if sys.platform.startswith("win"):
            def schtasks(name, tr, *when):
                return subprocess.run(["schtasks", "/Create", "/F", "/TN", rf"Keka\{name}",
                                       "/TR", tr, *when], capture_output=True).returncode == 0
            ok = True
            for name, action, t in (("PunchIn", "in", f"{ih:02d}:{im:02d}"),
                                    ("PunchOut", "out", f"{oh:02d}:{om:02d}")):
                ok = schtasks(name, f'"{exe}" --punch {action} --scheduled',
                              "/SC", "WEEKLY", "/D", "MON,TUE,WED,THU,FRI", "/ST", t) and ok
            ok = schtasks("Reauth", f'"{exe}" --check', "/SC", "HOURLY", "/MO", "6") and ok
            # ponytail: ONLOGON can need elevation via schtasks; the 6h task alone
            # still covers it, so a refused logon trigger doesn't fail the install.
            schtasks("ReauthLogon", f'"{exe}" --check', "/SC", "ONLOGON")
            return ok
    except Exception:
        return False


def schedule_status():
    """Is the OS-level schedule present? → {"punch": bool|None, "watchdog": bool|None}
    (None = can't tell on this OS). Read by the doctor and the startup repair."""
    out = {"punch": None, "watchdog": None}
    try:
        if sys.platform == "darwin":
            la = os.path.expanduser("~/Library/LaunchAgents")
            has = lambda n: os.path.exists(os.path.join(la, f"com.keka.{n}.plist"))
            out = {"punch": has("punchin") and has("punchout"), "watchdog": has("reauth")}
        elif sys.platform.startswith("linux"):
            method = linux_schedule_method()
            out["punch"] = method is not None
            if method == "systemd":
                r = subprocess.run(["systemctl", "--user", "is-enabled", "keka-check.timer"],
                                   capture_output=True, text=True, timeout=15)
                out["watchdog"] = r.stdout.strip() == "enabled"
            elif method == "cron":
                r = subprocess.run(["crontab", "-l"], capture_output=True, text=True, timeout=15)
                out["watchdog"] = any(("keka_check" in l or "--check" in l)
                                      for l in (r.stdout or "").splitlines())
        elif sys.platform.startswith("win"):
            q = lambda n: subprocess.run(["schtasks", "/Query", "/TN", rf"Keka\{n}"],
                                         capture_output=True, text=True).returncode == 0
            out = {"punch": q("PunchIn"), "watchdog": q("Reauth")}
    except (OSError, subprocess.SubprocessError):
        pass
    return out


def ensure_watchdog_schedule():
    """Compiled builds used to schedule only the punches, so the reauth
    watchdog never ran and the device pass could lapse with no warning. On app
    start, re-apply the schedule if the punches are there but the watchdog isn't.
    → True if it (re)installed. A user who never set a schedule is left alone."""
    if not FROZEN:
        return False
    st = schedule_status()
    if st["punch"] and st["watchdog"] is False:
        return bool(install_schedule_native(IN_TIME, OUT_TIME))
    return False
    return False


def desktop_app_installed():
    """Is the OS-native app wrapper (bundle / shortcut / .desktop) in place?"""
    if sys.platform == "darwin":
        return macos_app_bundle() is not None
    if sys.platform.startswith("win"):
        appdata = os.environ.get("APPDATA", "")
        lnk = os.path.join(appdata, "Microsoft", "Windows", "Start Menu",
                           "Programs", "Auto-Keka.lnk")
        return os.path.exists(lnk)
    return os.path.exists(os.path.expanduser(
        "~/.local/share/applications/auto-keka.desktop"))


def install_desktop_app():
    """Build + install the native app wrapper for this OS, so users launch
    'Auto-Keka' with an icon — never a python file. Best-effort → bool.

    macOS: assemble Auto-Keka.app and copy it to /Applications (or
    ~/Applications). Windows: Desktop + Start Menu shortcuts (icon, hidden
    console). Linux: ~/.local/share .desktop entry + icon."""
    pack = os.path.join(SCRIPT_DIR, "packaging")
    try:
        if sys.platform == "darwin":
            subprocess.run(["bash", os.path.join(pack, "build_macos_app.sh")],
                           capture_output=True, timeout=180)
            src = os.path.join(SCRIPT_DIR, "Auto-Keka.app")
            if not os.path.isdir(src):
                return False
            for dest_dir in ("/Applications", os.path.expanduser("~/Applications")):
                try:
                    os.makedirs(dest_dir, exist_ok=True)
                    dest = os.path.join(dest_dir, "Auto-Keka.app")
                    if os.path.isdir(dest):
                        shutil.rmtree(dest)
                    shutil.copytree(src, dest, symlinks=True)
                    return True
                except OSError:
                    continue
            return False
        if sys.platform.startswith("win"):
            r = subprocess.run(
                ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
                 "-File", os.path.join(pack, "build_windows_app.ps1")],
                capture_output=True, timeout=180)
            return r.returncode == 0
        r = subprocess.run(["bash", os.path.join(pack, "build_linux_app.sh")],
                           capture_output=True, timeout=180)
        return r.returncode == 0
    except Exception:
        return False
# ─────────────────────────────────────────────────────────────────────────────


def get_logger(log_file):
    # File handler always; console handler only for interactive runs. Under
    # launchd/cron, stdout is already redirected to the log file, so adding a
    # StreamHandler there would double every line. The windowed Windows build
    # started by Task Scheduler has NO stdout (None): calling .isatty() on it
    # crashed every scheduled punch and watchdog run before it logged a line.
    handlers = [logging.FileHandler(log_file, encoding="utf-8")]
    if getattr(sys, "stdout", None) and sys.stdout.isatty():
        handlers.append(logging.StreamHandler(sys.stdout))
    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s  %(levelname)s  %(message)s",
        handlers=handlers,
        force=True,
    )
    return logging.getLogger("keka")


# ── Captcha OCR ───────────────────────────────────────────────────────────────
def ocr_captcha(page):
    """Extract captcha text from the #imgCaptcha base64 PNG using tesseract."""
    img_src = page.get_attribute("#imgCaptcha", "src") or ""
    if "base64," not in img_src:
        return ""
    b64_data = img_src.split("base64,", 1)[1]

    # Captcha PNG has a transparent background — composite onto white first
    raw = Image.open(BytesIO(base64.b64decode(b64_data))).convert("RGBA")
    white = Image.new("RGBA", raw.size, (255, 255, 255, 255))
    white.paste(raw, mask=raw.split()[3])
    rgb = white.convert("RGB")

    # Binarize: any non-white pixel (any channel < 230) becomes black text
    pixels = rgb.load()
    w, h = rgb.size
    bw = Image.new("L", (w, h), 255)
    bw_px = bw.load()
    for y in range(h):
        for x in range(w):
            r, g, b = pixels[x, y]
            if r < 230 or g < 230 or b < 230:
                bw_px[x, y] = 0

    # Scale up 4x — improves tesseract accuracy on small captchas
    bw = bw.resize((bw.width * 4, bw.height * 4), Image.NEAREST)

    text = pytesseract.image_to_string(
        bw,
        config="--psm 7 --oem 1 -c tessedit_char_whitelist=ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789",
    ).strip()
    return "".join(text.split())


# ── Login helpers ─────────────────────────────────────────────────────────────
def goto_login_form(page, log):
    """Navigate to Keka and click 'Continue with Password' to reveal the form."""
    goto_resilient(page, BASE_URL, log, settle_ms=0)
    page.wait_for_timeout(2500)
    page.locator('button:has-text("Continue with Password")').first.click()
    page.wait_for_selector("#imgCaptcha", timeout=10_000)
    page.wait_for_timeout(500)
    log.info("Login form visible")


CAPTCHA_LEN = 5  # Keka captchas are always exactly 5 alphanumeric chars


def submit_credentials(page, log, max_attempts=12):
    """
    Fill email/password/captcha and submit, retrying the captcha until the
    login is accepted. Returns the URL after a successful password step
    (which for this tenant is the 2FA 'SendCode' page), or None on failure.
    """
    goto_login_form(page, log)

    for attempt in range(1, max_attempts + 1):
        captcha_text = ocr_captcha(page)
        log.info("Captcha OCR attempt %d: '%s'", attempt, captcha_text)

        # Captchas are always 5 chars — a different length means a bad OCR read,
        # so skip submitting (which would just waste a rejection) and reload.
        if len(captcha_text) != CAPTCHA_LEN:
            log.warning("OCR length %d != %d — reloading captcha", len(captcha_text), CAPTCHA_LEN)
            goto_login_form(page, log)
            continue

        page.fill("#email", EMAIL)
        page.fill("#password", PASSWORD)
        page.fill("#captcha", captcha_text)
        page.locator('button:has-text("Login")').first.click()
        page.wait_for_timeout(3000)

        url = page.url
        # Wrong captcha keeps us on the KekaLogin page; a correct one advances
        # to SendCode (2FA) or straight into the app.
        if "KekaLogin" in url:
            log.warning("Captcha rejected (attempt %d), retrying...", attempt)
            goto_login_form(page, log)
            continue

        log.info("Password step accepted — URL: %s", url)
        return url

    log.error("Failed password login after %d captcha attempts", max_attempts)
    return None


def is_logged_in(page):
    """True if the current page is inside the authenticated app (not the login).

    URL only — this says nothing about whether the page has RENDERED. Pair it
    with wait_for_attendance_ready() before reading anything off the page.
    """
    url = page.url
    return TENANT_HOST in url and "app.keka.com" not in url and "Account" not in url


LOGIN_BUTTON = 'button:has-text("Continue with Password")'
# The primary punch button's exact label for each action. Its PRESENCE is the
# punch state: "Web Clock-out" on screen means clocked in, and vice versa.
PUNCH_TEXT = {"in": "Web Clock-In", "out": "Web Clock-out"}


def on_login_page(page):
    """True if Keka has bounced to sign-in. The URL alone is not enough: the
    SPA keeps /#/me/attendance/logs until its own auth check redirects, which
    can land after goto's settle wait. That is how 2026-11-06's clock-out read
    a dead session as valid and gave up 4 minutes later on the login page."""
    return (classify_session_page(page.url, False, False) == "dead"
            or page.locator(LOGIN_BUTTON).count() > 0)


def _shown(page, label):
    """True if an element with exactly this text is VISIBLE; hidden ones don't count."""
    return page.locator(f'text="{label}" >> visible=true').count() > 0


def _already_clocked(page, action, log):
    """The idempotency check: the page shows the OTHER action's button. Only
    "Web Clock-In" is ambiguous — it is also Keka's placeholder while clocked
    in, and on a slow network it can outlast the settle. So before skipping a
    clock-out, give the real "Web Clock-out" 10s to turn up."""
    other = "out" if action == "in" else "in"
    if not _shown(page, PUNCH_TEXT[other]):
        return False
    if action == "out":
        try:
            page.locator(f'text="{PUNCH_TEXT["out"]}" >> visible=true').first.wait_for(
                state="visible", timeout=10_000)
            log.info("\"%s\" was Keka's placeholder — \"%s\" appeared, punching",
                     PUNCH_TEXT["in"], PUNCH_TEXT["out"])
            return False
        except PlaywrightError:
            pass
    return True


def wait_for_attendance_ready(page, log=None, timeout=120_000,
                              settle_ms=1500, settle_cap_ms=10_000):
    """Block until the attendance page has actually drawn its punch button.

    The URL is already /me/attendance/logs while Keka is still showing its
    loading splash, so is_logged_in() passes and the old code then slept a flat
    5s, logged "Session valid — attendance page loaded" and read the buttons off
    a page that was still a logo. On a slow load it found nothing and gave up:

        20:00:20  Navigation failed (attempt 1/3): net::ERR_NETWORK_CHANGED
        20:00:41  Session valid — attendance page loaded
        20:00:48  ERROR punch button not found on the attendance page

    — and the debug screenshot was the Keka splash. A clock-out was missed and
    the day was left open.

    Either button means the SPA is up: "Web Clock-In" when clocked out,
    "Web Clock-out" when clocked in. Waiting for whichever appears first costs
    nothing on a fast load and rides out a slow one. False if neither arrived.

    The default is generous because the punch path has nothing to lose by
    waiting: the units are Type=oneshot, whose systemd start timeout is
    infinity, and a punch that lands late still lands. Missing one costs a
    day of attendance; waiting two minutes costs nothing. Callers that would
    rather give up and retry later — the status probe — pass a shorter value.

    The login button is in the race too, so a dead session returns False in
    seconds instead of after the full timeout; callers check on_login_page().

    The first button is not the answer yet. Clocked in, Keka first draws a
    placeholder "Web Clock-In", then swaps in the real "Web Clock-out" 120-300 ms
    later (measured over 3 loads, 100 ms sampling). Returning on the placeholder
    made Dec 8's 20:00 clock-out log "Already clocked OUT" and skip. So once a
    punch button shows, wait until the visible In/Out state has held for
    settle_ms; if it keeps changing past settle_cap_ms, warn and return True.
    """
    settling = False
    try:
        page.locator(f'text="{PUNCH_TEXT["in"]}"').or_(
            page.locator(f'text="{PUNCH_TEXT["out"]}"')
        ).or_(page.locator(LOGIN_BUTTON)).first.wait_for(state="visible", timeout=timeout)
        if page.locator(LOGIN_BUTTON).count() > 0:
            if log:
                log.warning("Keka showed its sign-in page instead of attendance")
            return False
        settling = True
        state = (_shown(page, PUNCH_TEXT["in"]), _shown(page, PUNCH_TEXT["out"]))
        stable = waited = 0
        while stable < settle_ms:
            if waited >= settle_cap_ms:
                if log:
                    log.warning("Punch button kept changing for %ds — reading it anyway",
                                settle_cap_ms // 1000)
                break
            page.wait_for_timeout(100)
            waited += 100
            now = (_shown(page, PUNCH_TEXT["in"]), _shown(page, PUNCH_TEXT["out"]))
            stable = stable + 100 if now == state and any(now) else 0
            state = now
        return page.locator(LOGIN_BUTTON).count() == 0
    except PlaywrightError:
        if log and settling:
            log.warning("Attendance page changed during the wait for its punch button")
        elif log:
            log.warning("Attendance page still had not rendered after %ds",
                        timeout // 1000)
        return False


def save_session(ctx):
    """Persist the browser session, then lock the file to owner-only (0600).
    session.json holds auth cookies, so it must not be world-readable.
    Written to a tmp file and renamed into place so a crash mid-write can't
    corrupt an existing session."""
    tmp = SESSION_FILE + ".tmp"
    ctx.storage_state(path=tmp)
    try:
        os.chmod(tmp, 0o600)   # no-op-ish on Windows, harmless
    except OSError:
        pass
    os.replace(tmp, SESSION_FILE)


# ── Cross-process session lock ────────────────────────────────────────────────
# The UI app, the punch scripts, and the reauth setup all run load→relogin→save
# in SEPARATE processes; an in-process threading.Lock can't stop two of them
# interleaving and letting the stale login's cookies win the last write. This
# lock serializes those sequences. It is advisory and best-effort: callers get
# None on timeout and PROCEED — a punch must never be skipped over a lock.

def _acquire_session_lock(timeout=120, log=None):
    """Take the cross-process session lock. Returns an open file handle to pass
    to _release_session_lock, or None if the lock stayed busy past timeout."""
    try:
        f = open(SESSION_LOCK_FILE, "a+")
    except OSError:
        return None
    deadline = time.time() + timeout
    while True:
        try:
            if sys.platform.startswith("win"):
                import msvcrt
                f.seek(0)
                msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl
                fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return f
        except OSError:
            if time.time() >= deadline:
                if log:
                    log.warning("session lock busy after %ss — proceeding without it",
                                timeout)
                f.close()
                return None
            time.sleep(1.5)


def _release_session_lock(f):
    if not f:
        return
    try:
        if sys.platform.startswith("win"):
            import msvcrt
            f.seek(0)
            msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)
        else:
            import fcntl
            fcntl.flock(f, fcntl.LOCK_UN)
    except OSError:
        pass
    f.close()


# ── UI-driven headless login (email OTP entered in the app, no browser popup) ──
def request_email_otp(page, log):
    """On the 2FA 'SendCode' page, ask Keka to email the OTP. No-op if we're
    already on the code-entry page."""
    if "SendCode" not in page.url:
        return True
    for sel in ('button:has-text("Send code to email")',
                'a:has-text("Send code to email")',
                'button:has-text("email")', 'a:has-text("email")'):
        loc = page.locator(sel)
        if loc.count() and loc.first.is_visible():
            loc.first.click()
            page.wait_for_timeout(2500)
            log.info("Requested OTP to email")
            return True
    log.warning("'Send code to email' button not found")
    return False


def submit_otp(page, log, otp):
    """Fill the emailed OTP and submit. Returns True if login completes."""
    otp = "".join(str(otp).split())
    filled = False
    for sel in ('input[name="Code"]', 'input#Code', 'input[name*="code" i]',
                'input[id*="code" i]', 'input[placeholder*="code" i]',
                'input[type="tel"]', 'input[type="number"]',
                'input[type="text"]:not([type="hidden"])'):
        loc = page.locator(sel)
        if loc.count() and loc.first.is_visible():
            loc.first.fill(otp)
            filled = True
            log.info("OTP entered")
            break
    if not filled:
        log.error("OTP input field not found")
        return False
    clicked = False
    for sel in ('button:has-text("Login")', 'button:has-text("Verify")',
                'button:has-text("Submit")', 'button:has-text("Confirm")',
                'button:has-text("Sign in")', 'button:has-text("Continue")',
                'button[type="submit"]'):
        loc = page.locator(sel)
        if loc.count() and loc.first.is_visible():
            loc.first.click()
            clicked = True
            break
    if not clicked:
        page.keyboard.press("Enter")   # single-field form — Enter submits it
    page.wait_for_timeout(3500)
    return is_logged_in(page)


def interactive_login(otp_getter, log, headless=True):
    """
    Full login used by the GUI. Reuses the saved session if still valid;
    otherwise does password + OCR captcha, requests the email OTP, and calls
    otp_getter() (which blocks until the user types the code in the UI).

    otp_getter(retry=False) -> str|None   (None cancels)
    Returns True on success, False otherwise. Runs headless (no browser popup).
    """
    log_step("interactive_login: begin (headless=%s)", headless)
    with sync_playwright() as p:
        browser = launch_chromium(p, headless=headless)
        # Locked from BEFORE the state load: relogin decisions made on a stale
        # snapshot must not overwrite cookies another process just refreshed.
        _lk = _acquire_session_lock(timeout=60, log=log)
        state = SESSION_FILE if os.path.exists(SESSION_FILE) else None
        ctx = browser.new_context(storage_state=state)
        page = ctx.new_page()
        try:
            # 1) reuse existing session if it still works
            goto_resilient(page, ATTENDANCE_URL, log, settle_ms=0)
            page.wait_for_timeout(4000)
            if is_logged_in(page):
                if _lk:   # unlocked, this snapshot may be older than what's on disk
                    save_session(ctx)
                log.info("Existing session still valid")
                return True

            # 2) password + captcha
            url = submit_credentials(page, log)
            if not url:
                return False

            # 3) OTP, if the tenant asks for it (it does)
            if "SendCode" in url or "VerifyCode" in url:
                request_email_otp(page, log)
                ok, tries = False, 0
                while not ok and tries < 3:
                    otp = otp_getter(retry=(tries > 0))
                    if not otp:
                        log.info("Login cancelled by user")
                        return False
                    ok = submit_otp(page, log, otp)
                    tries += 1
                if not ok:
                    log.error("OTP not accepted after %d tries", tries)
                    return False

            # 4) warm up attendance origin + save
            try:
                goto_resilient(page, ATTENDANCE_URL, log, settle_ms=0)
                page.wait_for_timeout(4000)
            except Exception:
                pass
            save_session(ctx)
            log.info("Login complete — session saved")
            return True
        finally:
            _release_session_lock(_lk)
            browser.close()


# ── Desktop notifications (shared by the reauth watchdog and punch scripts) ──
def _ps_str(s):
    """Wrap s as a safe PowerShell single-quoted string literal ('' escapes ')."""
    return "'" + str(s).replace("'", "''") + "'"


def notify(message, title="Keka Attendance"):
    """Best-effort desktop notification (non-blocking). Silent if unsupported."""
    plat = sys.platform
    try:
        if plat == "darwin":
            subprocess.run(
                ["osascript", "-e",
                 f'display notification "{message}" with title "{title}" sound name "Glass"'],
                check=False,
            )
        elif plat.startswith("linux"):
            if shutil.which("notify-send"):
                subprocess.run(["notify-send", title, message], check=False)
        elif plat.startswith("win"):
            # PowerShell tray balloon — load both assemblies, pump the message
            # queue (DoEvents) so the balloon actually renders, then dispose.
            ps = (
                'Add-Type -AssemblyName System.Windows.Forms;'
                'Add-Type -AssemblyName System.Drawing;'
                '$n=New-Object System.Windows.Forms.NotifyIcon;'
                '$n.Icon=[System.Drawing.SystemIcons]::Information;'
                '$n.BalloonTipTitle=' + _ps_str(title) + ';'
                '$n.BalloonTipText=' + _ps_str(message) + ';'
                '$n.Visible=$true;$n.ShowBalloonTip(5000);'
                '[System.Windows.Forms.Application]::DoEvents();'
                'Start-Sleep -Milliseconds 6000;$n.Dispose();'
            )
            subprocess.run(["powershell", "-NoProfile", "-Command", ps], check=False)
    except Exception:
        pass


# ── Session history log (for the UI activity feed / "previous session info") ──
HISTORY_FILE = log_path("history.jsonl")


def log_history(kind, msg):
    """Append one activity/session event to logs/history.jsonl.
    kind: 'in' | 'out' | 'info'. Used by the punch scripts and the UI so you
    can always see previous clock-ins/outs and refreshes."""
    entry = {
        "ts": int(time.time() * 1000),
        "time": datetime.now().strftime("%H:%M"),
        "date": datetime.now().strftime("%Y-%m-%d"),
        "kind": kind,
        "msg": msg,
    }
    try:
        with open(HISTORY_FILE, "a", encoding="utf-8") as f:
            f.write(json.dumps(entry) + "\n")
        os.chmod(HISTORY_FILE, 0o600)
    except OSError:
        pass
    return entry


def read_history(n=200):
    """Return the last n history entries (oldest→newest)."""
    if not os.path.exists(HISTORY_FILE):
        return []
    out = []
    try:
        with open(HISTORY_FILE, encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if line:
                    try:
                        out.append(json.loads(line))
                    except ValueError:
                        pass
    except OSError:
        return []
    return out[-n:]


def last_punch_failure(hist, dismissed_ts=0):
    """The newest punch_failed() entry (or skipped clock-out) in hist
    (oldest→newest), unless a real punch of the same action came after it — the
    UI keeps it on screen until then, since the desktop pop-up is best-effort
    and easy to miss (KNOWN-ISSUES #11). Today's clock-in doesn't fix
    yesterday's clock-out. None once the user dismissed it (ts <= dismissed_ts)."""
    punched = set()
    for h in reversed(hist):
        msg = h.get("msg") or ""
        if h.get("kind") in ("in", "out"):
            punched.add(h["kind"])
        elif ((msg.startswith("Auto clock-") and "FAILED —" in msg)
              or msg.startswith("Missed auto clock-out not caught up")):
            if ("in" if msg.startswith("Auto clock-in") else "out") not in punched:
                if dismissed_ts and h.get("ts", 0) <= dismissed_ts:
                    return None
                return h
    return None


def dismissed_failure_ts():
    """History ts of the newest failure the user dismissed from the banner; 0 if none."""
    try:
        with open(os.path.join(DATA_DIR, "failure_dismissed"), encoding="utf-8") as f:
            return int(f.read().strip())
    except (OSError, ValueError):
        return 0


_DISMISS_LOCK = threading.Lock()


def dismiss_failure(ts):
    # max(): a stale page dismissing an older failure must not resurrect a newer one.
    # Locked so two dismissals (desk + phone) can't interleave read and write.
    p = os.path.join(DATA_DIR, "failure_dismissed")
    with _DISMISS_LOCK:
        ts = max(int(ts), dismissed_failure_ts())
        with open(p + ".tmp", "w", encoding="utf-8") as f:
            f.write(str(ts))
        os.replace(p + ".tmp", p)


# ── Time off: holidays / planned leave — auto-punch skips these dates ─────────
# Stored as a small JSON list in DATA_DIR: [{date:"YYYY-MM-DD", kind, note}].
def _valid_date(s):
    try:
        datetime.strptime(str(s).strip(), "%Y-%m-%d")
        return True
    except (ValueError, TypeError):
        return False


def load_timeoff():
    """Return the saved time-off entries (list of dicts), oldest date first.
    Never raises — a missing/corrupt file yields []."""
    try:
        with open(TIMEOFF_FILE, encoding="utf-8") as f:
            data = json.load(f)
        entries = [e for e in data
                   if isinstance(e, dict) and _valid_date(e.get("date"))]
        entries.sort(key=lambda e: e["date"])
        return entries
    except (OSError, ValueError):
        return []


def save_timeoff(entries):
    """Validate, de-dupe by date, sort, and persist. Returns the cleaned list."""
    clean, seen = [], set()
    for e in entries or []:
        d = str((e or {}).get("date", "")).strip()
        if not _valid_date(d) or d in seen:
            continue
        seen.add(d)
        kind = (e.get("kind") or "leave").strip().lower()
        if kind not in ("leave", "holiday", "wfh"):
            kind = "leave"
        clean.append({"date": d, "kind": kind, "note": str(e.get("note") or "")[:80]})
    clean.sort(key=lambda e: e["date"])
    tmp = TIMEOFF_FILE + ".tmp"
    try:
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(clean, f)
        os.replace(tmp, TIMEOFF_FILE)
    except OSError:
        pass
    return clean


def is_timeoff(date_str):
    """The matching time-off entry for a YYYY-MM-DD date, or None. Fail-open:
    any error returns None so a broken file can never block a real punch."""
    try:
        for e in load_timeoff():
            if e.get("date") == date_str:
                return e
    except Exception:
        pass
    return None


# ── Pause switch: auto-punch no-ops while paused (a user kill-switch) ──────────
def is_paused():
    """True if automation is paused. Fail-open: errors read as NOT paused, so a
    filesystem glitch never silently stops your punches."""
    try:
        return os.path.exists(PAUSE_FILE)
    except OSError:
        return False


def set_paused(paused):
    try:
        if paused:
            with open(PAUSE_FILE, "w", encoding="utf-8") as f:
                f.write(datetime.now().isoformat())
            os.chmod(PAUSE_FILE, 0o600)
        elif os.path.exists(PAUSE_FILE):
            os.remove(PAUSE_FILE)
        return True
    except OSError:
        return False


# ── Attendance stats + CSV export (derived from history.jsonl) ────────────────
def _hhmm_to_min(s):
    try:
        h, m = str(s).strip().split(":")[:2]
        return int(h) * 60 + int(m)
    except (ValueError, AttributeError):
        return None


def day_punches(history):
    """Collapse history into date -> {'in': first-in HH:MM, 'out': last-out HH:MM}."""
    days = {}
    for h in history or []:
        d, k, t = h.get("date"), h.get("kind"), h.get("time")
        if not d or k not in ("in", "out"):
            continue
        slot = days.setdefault(d, {"in": None, "out": None})
        if k == "in" and slot["in"] is None:
            slot["in"] = t
        elif k == "out":
            slot["out"] = t
    return days


def unclosed_workday(history, now=None):
    """The most recent weekday before today with a clock-in but no clock-out
    ("YYYY-MM-DD"), or None. A scheduled clock-out missed past midnight is never
    caught up (it would record a false time), so the watchdog reminds instead."""
    today = (now or _now()).strftime("%Y-%m-%d")
    return max((d for d, s in day_punches(history).items()
                if d < today and s["in"] and not s["out"] and _valid_date(d)
                and datetime.strptime(d, "%Y-%m-%d").weekday() < 5), default=None)


def attendance_stats(history, schedule_in="09:00", now=None):
    """Worked-time rollups for the current ISO week and calendar month.
    Pure over (history, schedule_in, now). 5-minute grace before 'late'.
    Returns {"week": {...}, "month": {...}} with days/minutes/late each."""
    now = now or datetime.now()
    sched = _hhmm_to_min(schedule_in) or 540
    week_start = now.date() - timedelta(days=now.weekday())
    month_key = now.strftime("%Y-%m")
    week = {"days": 0, "minutes": 0, "late": 0}
    month = {"days": 0, "minutes": 0, "late": 0}
    for d, slot in day_punches(history).items():
        try:
            dd = datetime.strptime(d, "%Y-%m-%d").date()
        except ValueError:
            continue
        in_m, out_m = _hhmm_to_min(slot["in"]), _hhmm_to_min(slot["out"])
        worked = out_m - in_m if (in_m is not None and out_m is not None and out_m > in_m) else 0
        present = in_m is not None
        late = present and in_m > sched + 5
        if week_start <= dd <= now.date():
            week["days"] += present
            week["minutes"] += worked
            week["late"] += late
        if d.startswith(month_key):
            month["days"] += present
            month["minutes"] += worked
            month["late"] += late
    return {"week": week, "month": month}


def history_to_csv(history):
    """One row per day: Date, Clock In, Clock Out, Worked (H:MM)."""
    import csv
    import io as _io
    buf = _io.StringIO()
    w = csv.writer(buf)
    w.writerow(["Date", "Clock In", "Clock Out", "Worked"])
    for d in sorted(day_punches(history)):
        slot = day_punches(history)[d]
        in_m, out_m = _hhmm_to_min(slot["in"]), _hhmm_to_min(slot["out"])
        worked = ""
        if in_m is not None and out_m is not None and out_m > in_m:
            mins = out_m - in_m
            worked = f"{mins // 60}:{mins % 60:02d}"
        w.writerow([d, slot["in"] or "", slot["out"] or "", worked])
    return buf.getvalue()


def export_history_csv(dest_dir=None):
    """Write the full attendance history to a CSV. Prefers ~/Desktop, falls
    back to DATA_DIR. Returns the written path."""
    if not dest_dir:
        desktop = os.path.join(os.path.expanduser("~"), "Desktop")
        dest_dir = desktop if os.path.isdir(desktop) else DATA_DIR
    path = os.path.join(dest_dir, f"auto-keka-attendance-{datetime.now():%Y%m%d}.csv")
    with open(path, "w", encoding="utf-8", newline="") as f:
        f.write(history_to_csv(read_history(1_000_000)))
    return path


# ── Update check (compare our version to the latest GitHub release) ───────────
# The Python analog of electron-updater: poll /releases/latest, semver-compare,
# and surface a "download" prompt. We do NOT self-replace the running binary
# (unsafe for a compiled one-file app) — we point the user at the release page.
RELEASES_PAGE = f"https://github.com/{GITHUB_REPO}/releases/latest"


def _semver_tuple(s):
    """('1.2.10') -> (1, 2, 10). Missing/garbage parts become 0; a trailing
    pre-release suffix (1.2.0-rc.1) is dropped for the numeric compare."""
    core = str(s or "").strip().lstrip("vV").split("-")[0].split("+")[0]
    parts = []
    for p in core.split(".")[:3]:
        try:
            parts.append(int(p))
        except ValueError:
            parts.append(0)
    while len(parts) < 3:
        parts.append(0)
    return tuple(parts)


def _is_newer(candidate, current):
    """True if version string `candidate` is strictly newer than `current`."""
    return _semver_tuple(candidate) > _semver_tuple(current)


def check_for_update(current=None, timeout=6):
    """Ask GitHub for the latest NON-prerelease and compare to our version.
    Pure network read — never raises. Returns:
      {available, current, latest, url, notes}
    with available=False (and latest=None) on any error, no release, or when
    we're already current. Pre-releases are skipped (the release pipeline tags
    them with a '-' suffix and marks them prerelease)."""
    current = current or APP_VERSION
    out = {"available": False, "current": current, "latest": None,
           "url": RELEASES_PAGE, "notes": ""}
    try:
        import urllib.request
        req = urllib.request.Request(
            f"https://api.github.com/repos/{GITHUB_REPO}/releases/latest",
            headers={"Accept": "application/vnd.github+json",
                     "User-Agent": f"Auto-Keka/{current}"})
        with urllib.request.urlopen(req, timeout=timeout) as r:
            data = json.loads(r.read().decode("utf-8"))
        if data.get("prerelease") or data.get("draft"):
            return out
        tag = data.get("tag_name") or ""
        out["latest"] = tag.lstrip("vV")
        out["url"] = data.get("html_url") or RELEASES_PAGE
        out["notes"] = (data.get("body") or "")[:2000]
        out["available"] = _is_newer(tag, current)
    except Exception:
        pass   # offline / rate-limited / no release yet — stay silent
    return out


# ── Session health (real token expiry, not elapsed-time guessing) ─────────────
def _jwt_exp(token):
    """The 'exp' claim (unix seconds) of a JWT, decoded WITHOUT verification —
    we only need the expiry our own saved token claims. None if unparseable."""
    try:
        payload = token.split(".")[1]
        payload = base64.urlsafe_b64decode(payload + "=" * (-len(payload) % 4))
        exp = json.loads(payload).get("exp")
        return int(exp) if exp else None
    except Exception:
        return None


def session_health():
    """
    Inspect session.json and report the REAL credential state — by decoding the
    saved Keka access-token JWT's own expiry and the cookies' expiry stamps —
    instead of inferring anything from elapsed wall-clock time. Instant (no
    browser). Keys:

      exists          session.json is present and readable
      token_exp       unix ts when the saved access token expires (None if none found)
      token_valid     True/False for that token, or None if no token found
      remember_exp    unix ts when the 2FA remember-device cookie expires (None if absent)
      remember_valid  True/False for that cookie, or None
      identity_exp    unix ts when the login cookie (.AspNetCore.Identity.Application)
                      expires (None if absent)
      identity_valid  True/False for that cookie, or None
      alive           best static verdict: False once the login cookie is dead,
                      else the access token's validity when known, else None
                      (unknown). A live probe (get_status) can override.
    """
    out = {"exists": False, "token_exp": None, "token_valid": None,
           "remember_exp": None, "remember_valid": None,
           "identity_exp": None, "identity_valid": None, "alive": None,
           "checked_at": int(time.time())}
    if not os.path.exists(SESSION_FILE):
        return out
    try:
        with open(SESSION_FILE, encoding="utf-8") as f:
            state = json.load(f)
    except (OSError, ValueError):
        return out
    out["exists"] = True
    now = time.time()

    # Access tokens: Keka's SPA keeps JWTs in localStorage (access_token,
    # id_token, and JWTs embedded in cached JSON blobs). Take the latest expiry.
    exps = []
    for origin in state.get("origins", []):
        for item in origin.get("localStorage", []):
            name = item.get("name") or ""
            value = item.get("value") or ""
            if name in ("access_token", "id_token"):
                e = _jwt_exp(value.strip().strip('"'))
                if e:
                    exps.append(e)
    if exps:
        out["token_exp"] = max(exps)
        out["token_valid"] = out["token_exp"] > now

    for c in state.get("cookies", []):
        if c.get("name") == "Identity.TwoFactorRememberMe":
            exp = c.get("expires") or 0
            if exp > 0:
                out["remember_exp"] = exp
                out["remember_valid"] = exp > now
        # The login cookie lives ~16h from the last password login and using the
        # app does not extend it, while the SPA keeps refreshing the access token
        # — so a live-looking token can sit on a dead session (2026-11-06).
        elif (c.get("name") == ".AspNetCore.Identity.Application"
              and (c.get("domain") or "").lstrip(".") == "app.keka.com"):
            exp = c.get("expires") or 0
            if exp > 0:
                out["identity_exp"] = exp
                out["identity_valid"] = exp > now

    out["alive"] = False if out["identity_valid"] is False else out["token_valid"]
    return out


def classify_session_page(url, has_out_btn, has_in_btn):
    """Sort a probed attendance page into a session verdict:
      'in'/'out' — inside the app with the punch button visible
      'dead'     — bounced to the identity/login flow: the session truly expired
      None       — anything ambiguous (SPA still settling, maintenance page,
                   network error page). Callers must treat None as "keep the
                   previous verdict", NOT as session-dead — flashing "Session
                   expired" over a slow page load was a long-standing false alarm.
    """
    u = url or ""
    if TENANT_HOST and TENANT_HOST in u and "app.keka.com" not in u and "Account" not in u:
        if has_out_btn:
            return "in"
        if has_in_btn:
            return "out"
        return None
    if "app.keka.com" in u or "Account" in u or "login" in u.lower():
        return "dead"
    return None


def get_status():
    """Headless probe: 'in'/'out' (logged in), 'dead' (login page — session
    expired), 'ratelimited' (Keka returned HTTP 429 — back off!), or None
    (unknown/transient — see classify_session_page)."""
    if not os.path.exists(SESSION_FILE):
        return None
    with sync_playwright() as p:
        b = launch_chromium(p, headless=True)
        ctx = b.new_context(storage_state=SESSION_FILE)
        page = ctx.new_page()
        # If Keka starts 429-ing us, STOP probing — hammering a rate-limited
        # portal only extends the block. Flag it so the caller backs off.
        flags = {"ratelimited": False}
        def _watch(resp):
            try:
                if resp.status == 429:
                    flags["ratelimited"] = True
            except Exception:
                pass
        page.on("response", _watch)
        try:
            goto_resilient(page, ATTENDANCE_URL)
            # Rate-limit check FIRST: a 429 never renders the buttons, so
            # waiting for them would stall this probe for the full timeout
            # before reporting what we already know.
            if flags["ratelimited"]:
                return "ratelimited"
            # Same trap as the punch path: the URL is right while the SPA is
            # still a splash screen, and both button counts would read 0 —
            # reporting "logged out" for a session that is perfectly fine.
            # Shorter than the punch path on purpose: this probe re-runs every
            # 15 minutes, and classify_session_page() maps "no buttons" to None
            # ("keep the previous verdict"), never to session-dead. Giving up
            # early is free here; blocking the probe for two minutes is not.
            wait_for_attendance_ready(page, timeout=30_000)
            # A login form can sit under the tenant URL until the SPA redirects
            if page.locator(LOGIN_BUTTON).count() > 0:
                return "dead"
            return classify_session_page(
                page.url,
                _shown(page, PUNCH_TEXT["out"]),
                _shown(page, PUNCH_TEXT["in"]))
        finally:
            b.close()


# ── Punch action ──────────────────────────────────────────────────────────────
def _click(locator, log, what):
    """Click; if another element covers it (e.g. a Keka announcement modal),
    fire the click on the element itself so the overlay can't intercept it.
    Any other click error, or a dispatch_event failure, propagates."""
    try:
        locator.click(timeout=5_000)
    except PlaywrightError as e:
        if "intercepts pointer events" not in str(e):
            raise          # e.g. a disabled button: don't force its handler
        log.warning("click on %s blocked (%s) — clicking the element directly",
                    what, str(e).partition("\n")[0])
        locator.dispatch_event("click", timeout=1_000)


def click_punch(page, log, action):
    """
    Clock in/out on the attendance page. This tenant uses a TWO-STEP flow:
      1. click the "Web Clock-In" / "Web Clock-out" primary link in Actions
      2. click the red "Clock-In" / "Clock-out" confirmation button

    action: 'in' or 'out'. Returns True if the primary button was clicked.
    Playwright text matching is case-insensitive, so casing is not an issue.
    """
    if action == "in":
        primary_selectors = [
            'a:has-text("Web Clock-In")',
            'button:has-text("Web Clock-In")',
            'a:has-text("Web Check-in")',
            'a:has-text("Punch In")',
        ]
        confirm_texts = ["Clock-In", "Clock In"]
    else:
        primary_selectors = [
            'a:has-text("Web Clock-out")',
            'button:has-text("Web Clock-out")',
            'a:has-text("Web Check-out")',
            'a:has-text("Punch Out")',
        ]
        confirm_texts = ["Clock-out", "Clock Out"]

    # ── Step 1: primary button ────────────────────────────────────────────────
    clicked = False
    for sel in primary_selectors:
        try:
            btn = page.locator(sel)
            if btn.count() > 0 and btn.first.is_visible():
                _click(btn.first, log, f"primary punch-{action} {sel}")
                log.info("Clicked primary punch-%s: %s", action, sel)
                clicked = True
                break
        except Exception as e:
            log.warning("Primary punch-%s %s failed: %s", action, sel, str(e).partition("\n")[0])
            continue
    if not clicked:
        return False

    # ── Step 2: confirmation button (exact text so we don't re-hit "Web Clock…")
    page.wait_for_timeout(2000)
    for ct in confirm_texts:
        try:
            confirm = page.locator(f'button:text-is("{ct}"), a:text-is("{ct}")')
            if confirm.count() > 0 and confirm.first.is_visible():
                _click(confirm.first, log, f"confirm punch-{action} {ct}")
                log.info("Clicked confirm punch-%s: %s", action, ct)
                return True
        except Exception as e:
            log.warning("Confirm punch-%s %s failed: %s", action, ct, str(e).partition("\n")[0])
            continue

    log.warning("No confirm button for punch-%s — treating primary click as final", action)
    return True


def cleanup_pngs(log):
    for f in glob.glob(tmp_path("keka_punch*.png")) + glob.glob(tmp_path("keka_captcha*.png")):
        try:
            os.remove(f)
        except Exception:
            pass
    log.info("Temp PNGs cleaned up")


def attempt_relogin(ctx, page, log):
    """
    Session expired — re-login headlessly with password + OCR captcha only.
    No OTP is needed while the TwoFactorRememberMe cookie is valid (~14 days),
    because that cookie is carried in the loaded session context.

    On success: re-saves session.json (rolling the cookies forward), lands back
    on the attendance page, and returns True. Returns False if the captcha step
    fails or the remember-device cookie has expired (OTP now required).
    """
    log.warning("Session expired — attempting auto-relogin (password + captcha, no OTP)...")
    pass_before = session_health().get("remember_exp")
    url = submit_credentials(page, log)
    if url is None:
        log.error("Auto-relogin failed at the password/captcha step")
        return False
    if "SendCode" in url or "VerifyCode" in url:
        log.error("Remember-device cookie expired — OTP required. Re-run: python keka_setup.py")
        return False

    page.wait_for_timeout(4000)
    if not is_logged_in(page):
        log.error("Auto-relogin did not reach the app")
        return False

    save_session(ctx)
    log.info("Auto-relogin succeeded — session re-saved")
    # Does a password relogin renew the 14-day device pass? Log it so we know.
    fmt = lambda ts: datetime.fromtimestamp(ts).strftime("%Y-%m-%d %H:%M") if ts else "none"
    log.info("Device pass expiry: %s → %s", fmt(pass_before),
             fmt(session_health().get("remember_exp")))
    goto_resilient(page, ATTENDANCE_URL, log)
    return True


def punch_failed(action, log, msg):
    """Make a failed punch VISIBLE — feed entry + desktop notification. A
    log-file line alone means nobody notices until payroll does (this app once
    lost two days of punches that way). kind='info' on purpose: 'in'/'out'
    history kinds are read back as real punch timestamps by the UI."""
    label = "in" if action == "in" else "out"
    log.error(msg)
    log_history("info", f"Auto clock-{label} FAILED — {msg}")
    if _held_failures is None:
        notify(f"Auto clock-{label} failed: {msg}")
    else:
        _held_failures.append(msg)


# A list while run_punch retries a scheduled punch: punch_failed collects the
# message there instead of notifying, so 9 failed attempts are not 9 pop-ups.
_held_failures = None
PUNCH_RETRIES = 8
PUNCH_RETRY_GAP = 15 * 60


# ── Scheduled runs: a caught-up punch must still make sense ───────────────────
def _now():
    return datetime.now()


def scheduled_punch_window(action, now=None, in_time=None, out_time=None):
    """May a SCHEDULED punch go ahead right now? → (ok, reason_if_not).

    Schedulers run missed jobs once the machine wakes (systemd timers, launchd),
    so a scheduled punch can fire hours late. Clocking in after the workday, or
    clocking out yesterday's session this morning, is worse than skipping — so a
    scheduled run only proceeds inside its own same-day window, Mon–Fri:
        in  → from KEKA_IN_TIME until KEKA_OUT_TIME
        out → from KEKA_OUT_TIME until midnight
    Manual punches (the app's buttons) never come through here. Fail-open: an
    unparseable or overnight schedule is not second-guessed."""
    now = now or _now()
    try:
        ih, im = _parse_hhmm(in_time or IN_TIME, 9, 0)
        oh, om = _parse_hhmm(out_time or OUT_TIME, 18, 0)
        start = now.replace(hour=ih, minute=im, second=0, microsecond=0)
        end = now.replace(hour=oh, minute=om, second=0, microsecond=0)
    except ValueError:
        return True, None
    if end <= start:
        return True, None
    if now.weekday() >= 5:
        return False, "it's the weekend"
    if action == "in":
        if now < start:
            return False, f"it's before {start:%H:%M}, so it was an earlier day's clock-in"
        if now >= end:
            return False, f"the workday already ended at {end:%H:%M}"
        return True, None
    if now < end:
        return False, (f"it's before {end:%H:%M}, so it was an earlier day's "
                       "clock-out — check that day in Keka")
    return True, None


def _scheduled_due(action):
    """Today's due time for a scheduled punch (for 'caught up late' notes)."""
    h, m = _parse_hhmm(IN_TIME if action == "in" else OUT_TIME,
                       9 if action == "in" else 18, 0)
    try:
        return _now().replace(hour=h, minute=m, second=0, microsecond=0)
    except ValueError:
        return None


def goto_resilient(page, url, log=None, attempts=3, settle_ms=5000):
    """Navigate to `url`, retrying a transient network failure.

    wait_for_network() only proves the host answered a moment ago. A laptop that
    just woke is often still switching interfaces, and Chromium then aborts the
    navigation already in flight:

        net::ERR_NETWORK_CHANGED at https://…/#/me/attendance/logs

    Nothing retried that, so a single wobble failed the whole punch and the day
    was silently lost. Retry a few times with a widening gap, re-checking the
    host in between; a punch is worth a couple of minutes of patience. Errors
    that are not network-shaped are raised immediately — there is no point
    waiting out a bad selector or an expired session.
    """
    for attempt in range(1, attempts + 1):
        try:
            page.goto(url, wait_until="domcontentloaded", timeout=30_000)
            page.wait_for_timeout(settle_ms)
            return
        except PlaywrightError as e:
            msg = str(e)
            transient = "net::" in msg or "Timeout" in msg or "timeout" in msg
            if not transient or attempt == attempts:
                raise
            wait = 10 * attempt
            if log:
                log.warning("Navigation failed (attempt %d/%d): %s — retrying in %ds",
                            attempt, attempts, msg.splitlines()[0], wait)
            log_step("goto_resilient: attempt %d failed (%s)", attempt,
                     msg.splitlines()[0], level=logging.WARNING)
            time.sleep(wait)
            # The interface may still be settling; give it a chance to come back
            # before burning the next attempt.
            wait_for_network(TENANT_HOST, timeout=wait, interval=2)


def wait_for_network(host, timeout=120, interval=5):
    """True once `host:443` accepts a TCP connection. A punch caught up on wake
    fires before Wi-Fi has reconnected; without this it fails instantly."""
    import socket
    deadline = time.monotonic() + timeout
    while True:
        try:
            socket.create_connection((host, 443), timeout=interval).close()
            return True
        except OSError:
            if time.monotonic() >= deadline:
                return False
            time.sleep(interval)


# ── Main entry for the cron scripts ───────────────────────────────────────────
def run_punch(action, log_file, scheduled=False):
    """
    Load the saved session and click punch-in/out. No login, no 2FA.
    Exits 1 (with a clear message) if session.json is missing or expired.
    scheduled=True (the OS scheduler passes --scheduled) adds the catch-up
    window, a wait for the network, and retries every 15 min while the window
    is open; the app's manual buttons leave it off (one attempt).
    """
    log = get_logger(log_file)
    label = "In" if action == "in" else "Out"
    log.info("=== Keka Punch-%s started ===", label)
    log_step("run_punch: clock-%s started (scheduled=%s)", action, scheduled)

    # Kill-switch and time-off gates run BEFORE anything else and are fail-open
    # (is_paused/is_timeoff swallow errors → punch proceeds), so a bad flag or a
    # corrupt timeoff.json can never wrongly BLOCK a punch — only a deliberate
    # entry does. Skips are logged as neutral history, not failures.
    today = datetime.now().strftime("%Y-%m-%d")
    if is_paused():
        log.info("Automation paused — skipping punch-%s", label)
        log_history("info", f"Auto clock-{action} skipped — automation paused")
        return
    off = is_timeoff(today)
    if off:
        why = off.get("kind", "leave")
        log.info("Time off today (%s) — skipping punch-%s", why, label)
        log_history("info", f"Auto clock-{action} skipped — {why} day")
        return

    if scheduled:
        ok, why = scheduled_punch_window(action)
        if not ok:
            log.info("Scheduled punch-%s not caught up — %s", label, why)
            log_history("info", f"Missed auto clock-{action} not caught up — {why}")
            # Every case, the weekend one too: a clock-out punched late records
            # a false time, so the day can only be fixed by hand in Keka.
            if action == "out":
                notify("Auto-Keka missed a clock-out while this computer was off or asleep — "
                       "open Keka and fix that day's clock-out by hand")
            return
        due = _scheduled_due(action)
        if due and _now() - due > timedelta(minutes=2):
            log.info("Catching up punch-%s that was due %s", label, f"{due:%H:%M}")
            log_history("info", f"Catching up missed auto clock-{action} (was due {due:%H:%M})")

    if not scheduled:
        return _punch_once(action, log, scheduled)

    # Retry here, not in the scheduler: Task Scheduler, launchd and cron can't
    # retry on an exit code, and the systemd units have no Restart=. Each
    # attempt takes and releases the session lock itself, so the app can sign
    # in during the gap.
    global _held_failures
    started = int(time.time() * 1000)   # same unit as history "ts"
    gap = timedelta(seconds=PUNCH_RETRY_GAP)
    deadline = _now() + gap * PUNCH_RETRIES   # attempts can take minutes each
    out_due = _scheduled_due("out")
    fix = "Fix it in Keka by hand."
    try:
        for attempt in range(PUNCH_RETRIES + 1):
            _held_failures = []
            try:
                r = _punch_once(action, log, scheduled)
                if attempt:
                    notify(f"Auto clock-{action} succeeded on retry at {_now():%H:%M}")
                return r
            except SystemExit as e:
                if e.code in (0, None):
                    raise
                err = e
            except Exception as e:
                err = e
            last = _held_failures[-1] if _held_failures else "see the punch log"
            if getattr(err, "code", None) == 2:   # waiting won't fix it
                stop = "can't be retried"
                fix = f"Open Auto-Keka, sign in, and clock {action} from the app."
                break
            nxt = _now() + gap
            # A clock-in retry still running when the clock-out job starts can
            # land after it: the clock-out finds nothing to do and the day stays
            # open. So the last clock-in retry starts a full gap before clock-out.
            if (attempt == PUNCH_RETRIES or nxt > deadline
                    or (action == "in" and out_due and nxt + gap > out_due)):
                stop = f"gave up after {attempt + 1} attempts"
                break
            if attempt == 0:
                plan = f"will retry every {PUNCH_RETRY_GAP // 60} min until {deadline:%H:%M} at the latest"
                log.warning("Punch-%s failed — %s", label, plan)
                log_history("info", f"Auto clock-{action} {plan}")
                notify(f"Auto clock-{action} failed: {last} — {plan}")
            time.sleep(PUNCH_RETRY_GAP)
            # sleep() doesn't count suspended time on Linux; the clock does
            ok, why = scheduled_punch_window(action)
            if not ok:
                stop = f"stopped retrying — {why}"
                break
            if _now() > deadline:
                stop = f"gave up after {attempt + 1} attempts"
                break
            why = ("automation paused" if is_paused()
                   else "time off today" if is_timeoff(today) else None)
            if why:
                log.info("No more retries of punch-%s — %s", label, why)
                log_history("info", f"Auto clock-{action} retries stopped — {why}")
                return
            if any(h.get("kind") == action and h.get("ts", 0) >= started
                   for h in read_history(50)):
                log.info("Clocked %s by hand meanwhile — no more retries", action)
                log_history("info", f"Auto clock-{action} retries stopped — clocked {action} by hand")
                return
            log.info("Retrying punch-%s (attempt %d of %d)", label, attempt + 2, PUNCH_RETRIES + 1)
    finally:
        _held_failures = None
    log.error("Punch-%s %s", label, stop)
    log_history("info", f"Auto clock-{action} {stop} — {fix}")
    notify(f"Auto clock-{action} failed: {last} — {stop}. {fix}")
    raise err


def _punch_once(action, log, scheduled):
    """One punch attempt after run_punch's gates. Exits non-zero or raises on
    failure; run_punch decides whether to try again. Exit 2 = needs the user
    (no credentials/session, no tesseract, OTP required): never retried, since
    each retry of a relogin is another captcha round that risks Keka flagging
    the account."""
    label = "In" if action == "in" else "Out"
    if scheduled and not wait_for_network(TENANT_HOST):
        punch_failed(action, log, f"no network connection to {TENANT_HOST} after 2 minutes")
        sys.exit(1)

    if not EMAIL or not PASSWORD:
        punch_failed(action, log,
                     f"KEKA_EMAIL / KEKA_PASSWORD missing — set them in {ENV_FILE}")
        sys.exit(2)

    if not os.path.exists(SESSION_FILE):
        punch_failed(action, log,
                     "no saved session — open Auto-Keka and sign in")
        sys.exit(2)

    _lk = None
    try:
        with sync_playwright() as p:
            # Launch BEFORE locking: a Chromium reinstall can take minutes and
            # must not hold session.lock while other runs wait on it.
            browser = launch_chromium(p, headless=True)
            _lk = _acquire_session_lock(timeout=120, log=log)
            ctx     = browser.new_context(storage_state=SESSION_FILE)
            page    = ctx.new_page()

            def reach_attendance():
                """Wait for the punch buttons; if Keka bounced to sign-in
                (now, or late, after the SPA's auth check), log in again.
                The three outcomes: ready → True; still a splash → False
                (caller reloads/retries); dead and no relogin → exit 1, or
                2 when Keka wants an OTP."""
                ready = is_logged_in(page) and wait_for_attendance_ready(page, log)
                if not ready and on_login_page(page):
                    # Recover automatically (password + captcha, no OTP for ~14 days)
                    if not attempt_relogin(ctx, page, log):
                        otp = "SendCode" in page.url or "VerifyCode" in page.url
                        shot = tmp_path(f"keka_punch{action}_expired_{datetime.now():%Y%m%d_%H%M%S}.png")
                        page.screenshot(path=shot)
                        punch_failed(action, log,
                                     ("session expired and Keka wants an OTP" if otp else
                                      "session expired and automatic sign-in failed") +
                                     " — open Auto-Keka and press Refresh to sign in again")
                        log.error("Screenshot: %s", shot)
                        browser.close()
                        sys.exit(2 if otp else 1)
                    ready = wait_for_attendance_ready(page, log)
                return ready

            # Go straight to the attendance page using the saved session.
            # NOTE: the Keka SPA polls in the background and never reaches
            # "networkidle" — use "domcontentloaded" + a fixed settle wait instead.
            goto_resilient(page, ATTENDANCE_URL, log)
            if reach_attendance():
                log.info("Session valid — attendance page loaded")
            else:
                log.warning("Attendance page not ready — trying the punch anyway")

            # Idempotency guard: skip if already in the desired state, i.e. the
            # page shows the OTHER action's button. Logged as kind "info": the
            # UI reads "in"/"out" history back as real punch timestamps.
            other = "out" if action == "in" else "in"
            if _already_clocked(page, action, log):
                log.info("Already clocked %s — nothing to do", action.upper())
                log_history("info", f"Already clocked {action} — no double-punch")
                browser.close()
                cleanup_pngs(log)
                return

            if not click_punch(page, log, action):
                # SPA may still be settling (or another tab just changed state).
                # Reload, re-check idempotency, and try once more before failing.
                log.warning("Punch-%s button not found — reloading and retrying", action)
                goto_resilient(page, ATTENDANCE_URL, log, settle_ms=0)
                reach_attendance()
                if _already_clocked(page, action, log):
                    log.info("Already clocked %s after reload — nothing to do", action.upper())
                    log_history("info", f"Already clocked {action} — no double-punch")
                    browser.close(); cleanup_pngs(log); return
                if not click_punch(page, log, action):
                    shot = tmp_path(f"keka_punch{action}_debug_{datetime.now():%Y%m%d_%H%M%S}.png")
                    page.screenshot(path=shot)
                    punch_failed(action, log,
                                 f"punch button not found on the attendance page "
                                 f"(screenshot: {shot})")
                    browser.close()
                    sys.exit(1)

            # click_punch is also True when no confirm dialog showed up, so it
            # proves nothing. A punch that landed swaps in the other button —
            # sometimes only after a reload. Failing a punch that did land would
            # make the retry see "already clocked" and never record it.
            try:
                page.locator(f'text="{PUNCH_TEXT[other]}"').first.wait_for(
                    state="visible", timeout=30_000)
            except PlaywrightError:
                log.warning("Punch-%s not confirmed yet — reloading to check", action)
                goto_resilient(page, ATTENDANCE_URL, log, settle_ms=0)
                wait_for_attendance_ready(page, log)
                if not _shown(page, PUNCH_TEXT[other]):
                    shot = tmp_path(f"keka_punch{action}_unconfirmed_{datetime.now():%Y%m%d_%H%M%S}.png")
                    page.screenshot(path=shot)
                    punch_failed(action, log,
                                 f"clicked the punch button but \"{PUNCH_TEXT[other]}\" never "
                                 f"appeared — check Keka (screenshot: {shot})")
                    browser.close()
                    sys.exit(1)
            # Recorded before anything below can throw and lose it
            log_history(action, f"Clocked {'in' if action == 'in' else 'out'}")

            # Re-save session so its expiry keeps rolling forward — unless the
            # lock timed out: then another process may have saved fresher cookies.
            if _lk:
                try:
                    save_session(ctx)
                except Exception:
                    pass

            shot = tmp_path(f"keka_punch{action}_{datetime.now():%Y%m%d_%H%M%S}.png")
            page.screenshot(path=shot)
            log.info("Screenshot: %s", shot)
            log.info("=== Punch-%s complete ===", label)
            browser.close()
    except pytesseract.TesseractNotFoundError:
        punch_failed(action, log, "captcha reader (tesseract) is not installed — install it "
                                  "(Linux: tesseract-ocr tesseract-ocr-eng), then retry")
        sys.exit(2)
    except Exception as e:
        log.exception("Unhandled error during Punch-%s", label)
        punch_failed(action, log, "browser (Chromium) is missing and reinstalling it failed — "
                                  "open Auto-Keka to finish setup" if _MISSING_EXE in str(e)
                     else "unexpected error — see the punch log")
        raise
    finally:
        _release_session_lock(_lk)

    cleanup_pngs(log)
