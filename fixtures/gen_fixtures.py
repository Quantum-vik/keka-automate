"""Golden fixtures for the Auto-Keka 2.0 Rust rewrite, generated from the Python app.

    python3 fixtures/gen_fixtures.py                    # license/ and samples/ (needs `cryptography`)
    python3 fixtures/gen_fixtures.py --machine-id-only  # print this host's machine id JSON (CI log)

All synthetic: license vectors use a THROWAWAY Ed25519 key from a fixed seed (reruns are
byte-identical); samples follow the shapes in keka_common.py / keka_ui.py.
"""

import ast
import base64
import hashlib
import json
import os
import sys
from datetime import datetime, timedelta, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
# Block keka_common: license.py's guarded import of it would create and log into the real data
# folder and import Playwright. license.py then falls back to its own folder.
sys.modules["keka_common"] = None
import license as lic  # noqa: E402


def write(rel, text):
    path = os.path.join(HERE, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(text.encode())


def dump(obj):
    return json.dumps(obj, indent=2, ensure_ascii=False) + "\n"


def print_machine_id():
    """This host's id source text, unparsed, beside license.machine_id(). Printed, never saved."""
    if sys.platform == "darwin":
        import subprocess
        out = subprocess.run(["ioreg", "-rd1", "-c", "IOPlatformExpertDevice"],
                             capture_output=True, text=True).stdout
        source = next((line for line in out.splitlines() if "IOPlatformUUID" in line), "")
    elif sys.platform == "win32":
        import winreg
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Cryptography") as k:
            source = winreg.QueryValueEx(k, "MachineGuid")[0]
    else:
        path = next(p for p in ("/etc/machine-id", "/var/lib/dbus/machine-id") if os.path.exists(p))
        with open(path, "rb") as f:
            source = f.read().decode()
    print(dump({"platform": sys.platform, "source": source, "raw": lic._raw_machine_id(),
                "machine_id": lic.machine_id()}), end="")


# A fake raw id and its hash, by license.machine_id's own formula: the vectors' host id.
FAKE_RAW = "00000000-fake-0000-0000-000000000000"


def gen_license():
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

    key = Ed25519PrivateKey.from_private_bytes(hashlib.sha256(b"auto-keka throwaway").digest())
    pub_hex = key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex()

    def b64(b):  # tools/gen_license.py's _b64 and payload serialization
        return base64.urlsafe_b64encode(b).decode().rstrip("=")

    def sign(claims):
        p = json.dumps(claims, separators=(",", ":")).encode()
        return b64(p) + "." + b64(key.sign(p))

    base = {"n": "Test User", "e": "test@example.com", "x": 0, "p": "pro"}
    real_public_key_hex = lic.PUBLIC_KEY_HEX  # the shipped key, before the throwaway replaces it
    real_raw = lic._raw_machine_id
    lic._raw_machine_id = lambda: FAKE_RAW
    fake_machine = lic.machine_id()
    lic._raw_machine_id = real_raw
    bound = dict(base, m=fake_machine)
    good = sign(bound)
    payload, sig = good.split(".")
    padded = ".".join(part + "=" * (-len(part) % 4) for part in good.split("."))
    vectors = {  # name: (key, valid[, host machine_id overriding the manifest's])
        "valid_perpetual": (good, True),
        "valid_expiring": (sign(dict(bound, x=4102444800)), True),  # 2100-01-01
        "expired": (sign(dict(bound, x=946684800)), False),  # 2000-01-01
        "wrong_machine": (sign(dict(bound, m="0000000000000000")), False),
        "machine_unlocked": (sign(base), True),  # no "m": any machine
        "tampered_payload": (sign(dict(bound, p="enterprise")).split(".")[0] + "." + sig, False),
        "bad_signature": (payload + "." + ("B" if sig[0] == "A" else "A") + sig[1:], False),
        "malformed": (good.replace(".", ""), False),
        "bound_host_id_unreadable": (good, False, ""),  # fails closed
        "empty_m": (sign(dict(base, m="")), True),  # falsy "m": any machine
        "surrounding_whitespace": ("  " + good + "  \r\n", True),
        "padded_base64": (padded, True),
    }
    # Verdicts are checked against license.verify_key itself, on the throwaway key.
    lic.PUBLIC_KEY_HEX = pub_hex
    out = []
    for name, (k, valid, *host) in vectors.items():
        lic.machine_id = lambda: host[0] if host else fake_machine
        claims = lic.verify_key(k)
        assert (claims is not None) == valid, name
        out.append({"name": name, "key": k, "valid": valid, "claims": claims}
                   | ({"machine_id": host[0]} if host else {}))
    write("license/manifest.json", dump({
        "public_key_hex": pub_hex, "real_public_key_hex": real_public_key_hex,
        "machine_id": fake_machine,
        "machine_id_derivation": {"raw": FAKE_RAW, "machine_id": fake_machine},
        "vectors": out}))
    return fake_machine


def load_env(path):
    """keka_common._load_env's real source, run alone: importing keka_common has side effects."""
    with open(os.path.join(os.path.dirname(HERE), "keka_common.py"), encoding="utf-8") as f:
        fn = next(n for n in ast.parse(f.read()).body
                  if isinstance(n, ast.FunctionDef) and n.name == "_load_env")
    ns = {"os": os, "ENV_FILE": path}
    exec(compile(ast.Module([fn], []), "keka_common.py", "exec"), ns)
    return ns["_load_env"]()


IST = timezone(timedelta(hours=5, minutes=30))
TENANT = "https://example.keka.com"


def ts(day, hhmm):
    return int(datetime.strptime(f"2026-12-{day:02d} {hhmm}", "%Y-%m-%d %H:%M")
               .replace(tzinfo=IST).timestamp())


def gen_samples(fake_machine):
    token_exp = ts(10, "18:00")
    remember_exp, identity_exp = ts(19, "09:00") + 0.654321, ts(11, "01:00") + 0.123456
    jwt_body = base64.urlsafe_b64encode(json.dumps({"exp": token_exp}).encode()).decode().rstrip("=")
    cookie = {"domain": "app.keka.com", "path": "/", "httpOnly": True, "secure": True,
              "sameSite": "Lax"}
    stored_ms = str(ts(10, "08:00") * 1000)
    # Playwright storage state, with the names keka_common.session_health reads.
    write("samples/session.json", dump({
        "cookies": [
            dict(cookie, name=".AspNetCore.Identity.Application", value="fake-identity",
                 expires=identity_exp),
            dict(cookie, name="Identity.TwoFactorRememberMe", value="fake-remember-me",
                 expires=remember_exp),
            dict(cookie, name="fake-session-cookie", value="fake", expires=-1),
        ],
        "origins": [{"origin": TENANT, "localStorage": [
            # Plain strings, as the SPA stores them.
            {"name": "access_token", "value": f"e30.{jwt_body}.fake-access-signature"},
            {"name": "id_token", "value": f"e30.{jwt_body}.fake-id-signature"},
            {"name": "refresh_token", "value": "fake-refresh-token"},
            {"name": "expires_at", "value": str(token_exp * 1000)},
            {"name": "access_token_stored_at", "value": stored_ms},
            {"name": "id_token_stored_at", "value": stored_ms},
        ]}],
    }))

    # update_env's output, and a hand-edited Windows file (BOM, CRLF, quotes, junk line).
    write("samples/plain.env",
          "# Keka credentials + settings. Private — keep chmod 600.\n"
          f"KEKA_BASE_URL={TENANT}\nKEKA_EMAIL=test@example.com\nKEKA_PASSWORD=fake-password\n"
          "KEKA_IN_TIME=09:00\nKEKA_OUT_TIME=18:00\nKEKA_ONBOARDED=1\n")
    write("samples/bom-quoted.env",
          f"\ufeffKEKA_BASE_URL=\"{TENANT}\"\r\n# edited by hand\r\n"
          "KEKA_EMAIL = 'test@example.com'\r\nKEKA_PASSWORD=\"fake=pass'word\"\r\n"
          "\r\nnot a setting\r\nKEKA_IN_TIME=09:30\r\n")
    for name in ("plain", "bom-quoted"):
        env = load_env(os.path.join(HERE, f"samples/{name}.env"))
        write(f"samples/{name}.expected.json", dump(env))

    # keka_common.log_history lines (json.dumps defaults).
    hist = [{"ts": ts(d, t) * 1000, "time": t, "date": f"2026-12-{d:02d}", "kind": k, "msg": m}
            for d, t, k, m in [
                (7, "09:00", "in", "Clocked in (scheduled)"),
                (7, "18:05", "out", "Clocked out (scheduled)"),
                (8, "09:12", "in", "Clocked in"),
                (8, "18:00", "out", "Clocked out (scheduled)"),
                (9, "09:01", "in", "Clocked in (scheduled)"),
                (9, "18:02", "info", "Auto clock-out FAILED — session expired, sign in again"),
                (10, "09:02", "in", "Clocked in (scheduled)"),
            ]]
    lines = [json.dumps(h) + "\n" for h in hist]
    lines.insert(4, "\n")  # read_history skips a blank line and a half-written last line
    write("samples/history.jsonl", "".join(lines) + lines[-1][:30])

    timeoff = [{"date": "2026-12-11", "kind": "leave", "note": "Doctor"},
               {"date": "2026-12-18", "kind": "wfh", "note": ""},
               {"date": "2026-12-25", "kind": "holiday", "note": "Christmas"}]
    write("samples/timeoff.json", json.dumps(timeoff))  # save_timeoff's json.dump

    # Every key keka_ui.Backend.get_state returns, at `now`, for the history above.
    week = [("Mon", 7, "09:00", "18:05", False), ("Tue", 8, "09:12", "18:00", False),
            ("Wed", 9, "09:01", "—", True), ("Thu", 10, "09:02", "—", False),
            ("Fri", 11, "—", "—", False)]
    stats = {"days": 4, "minutes": 545 + 528, "late": 1}  # Tue 09:12 > 09:00 + 5 min grace
    write("samples/state.json", dump({"now": "2026-12-10T10:00:00+05:30", "state": {
        "licensed": True, "licenseName": "Test User", "machineId": fake_machine,
        "clockedIn": True, "clockInAt": hist[-1]["ts"], "clockOutAt": None,
        "scheduleIn": "09:00", "scheduleOut": "18:00",
        "sessionDaysLeft": 8, "sessionAlive": True,
        "tokenExpiresAt": token_exp * 1000, "identityExpiresAt": identity_exp * 1000,
        "lastFailure": hist[5], "unclosedDay": "2026-12-09",
        "week": [{"day": n, "date": f"12/{d}", "iso": f"2026-12-{d:02d}", "in": i, "out": o,
                  "today": d == 10, "dim": d > 10, "open": op} for n, d, i, o, op in week],
        "activity": [{k: h[k] for k in ("time", "msg", "kind", "date")} for h in reversed(hist)],
        "depsReady": True, "onboarded": True, "paused": False,
        "timeoff": timeoff, "todayOff": None,
        "stats": {"week": stats, "month": stats},
        "version": "1.0.24",
        "update": {"available": True, "current": "1.0.24", "latest": "1.0.25",
                   "url": "https://github.com/Quantum-vik/keka-automate/releases/latest",
                   "notes": "Fixes."},
        "rateLimited": False, "needsReauth": False,
        "config": {"url": TENANT, "email": "test@example.com", "configured": True},
    }}))


if __name__ == "__main__":
    if "--machine-id-only" in sys.argv:
        print_machine_id()
    else:
        gen_samples(gen_license())
