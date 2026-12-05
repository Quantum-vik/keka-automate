"""click_punch must still punch when a Keka announcement modal covers the page.

A covering element leaves the button "visible", so Playwright's click waited
out its 30 s actionability timeout, the error was swallowed and the punch
failed as "punch button not found". Real headless Chromium, local HTML only.
"""
import logging
import time

import pytest

import keka_common as kc

try:
    from playwright._impl._driver import compute_driver_executable
    compute_driver_executable()
    HAVE_DRIVER = True
except Exception:
    HAVE_DRIVER = False

PAGE = """
<button id="p">Web Clock-out</button>
<script>
document.getElementById('p').onclick = () => {
  window.clicked = (window.clicked || 0) + 1;
  const c = document.createElement('button');
  c.textContent = 'Clock-out';
  c.onclick = () => { window.confirmed = (window.confirmed || 0) + 1; };
  document.body.appendChild(c);
};
</script>
<div style="position:fixed;inset:0;z-index:9999;background:rgba(0,0,0,.5)">Microsoft Outage</div>
"""


@pytest.mark.skipif(not HAVE_DRIVER, reason="needs the Playwright driver")
def test_click_punch_clicks_through_overlay(monkeypatch):
    # conftest points XDG_DATA_HOME at a temp dir, so the import-time pin aims at
    # an empty browsers dir; use the real per-user one and never download.
    monkeypatch.delenv("XDG_DATA_HOME", raising=False)
    monkeypatch.setenv("PLAYWRIGHT_BROWSERS_PATH", kc._default_browsers_dir())
    with kc.sync_playwright() as p:
        try:   # plain launch: launch_chromium would download a missing build
            browser = p.chromium.launch(headless=True)
        except kc.PlaywrightError as e:
            if kc._MISSING_EXE not in str(e):
                raise
            pytest.skip("Chromium not installed")
        try:
            page = browser.new_page()
            page.set_content(PAGE)
            t0 = time.monotonic()
            assert kc.click_punch(page, logging.getLogger("test-overlay"), "out") is True
            assert time.monotonic() - t0 < 15
            assert page.evaluate("window.clicked") == 1
            assert page.evaluate("window.confirmed") == 1
        finally:
            browser.close()
