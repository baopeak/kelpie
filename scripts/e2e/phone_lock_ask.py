"""A phone that missed its five minutes to set up the app lock asks the computer, and goes on to Face ID once the person allows it there.

    python -X utf8 scripts/e2e/phone_lock_ask.py <kelpied.exe> <out-dir>

<kelpied.exe> is a debug build (only that build takes this script for the Kelpie app, and answers the OS verification from
`KELPIE_TEST_USER_PRESENCE=approve`), built after `cd app && pnpm build:phone`: the page is the one the daemon embeds. Needs Playwright for
Python with Chromium and `cryptography`.

Isolation as the other phone scripts (phone_support.isolate): this process's own endpoint and data folder, set before anything starts, so the
user's daemon and data are never reached; the daemon started here is stopped at the end. The page is an iPhone-sized Chromium at
https://localhost with a certificate made for this run; Face ID is Chromium's virtual authenticator (CDP WebAuthn).

The five minutes are not waited out: a daemon restart forgets the window, as it does for anyone (`lock.rs`). The desktop's Allow is the
verified `mobile.reset_lock` called on the app's connection, as the desktop's dialog calls it; the dialog itself is not driven here.
Writes <out-dir>/NN-state.png (portrait iPhone) and prints each check.
"""
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phone_support as ps  # noqa: E402

EXE, OUT = sys.argv[1], os.path.abspath(sys.argv[2])
WORK = ps.isolate("lock-ask")
os.makedirs(OUT, exist_ok=True)
PORT = 48230
IPHONE_UA = "Mozilla/5.0 (iPhone; CPU iPhone OS 26_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Mobile/15E148 Safari/604.1"
FAILED = []
SHOTS = []


def check(what, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}" + ("" if ok else f"  [{detail}]"), flush=True)
    if not ok:
        FAILED.append(what)


def face(page):
    return page.evaluate("() => document.querySelector('[data-lock-screen]')?.dataset.lockScreen ?? null")


def wait_for(fn, timeout=20.0):
    end = time.time() + timeout
    while time.time() < end:
        v = fn()
        if v:
            return v
        time.sleep(0.2)
    return fn()


def audit(d, action):
    return d.call("mobile.audit", {"action": action, "limit": 50})["entries"]


def main():
    from playwright.sync_api import sync_playwright

    d = ps.Daemon(EXE).start()
    cert, key = ps.certificate_for_loopback(WORK)
    d.call("mobile.enable", {"ip": "127.0.0.1", "port": PORT, "cert": cert, "key": key})
    try:
        with sync_playwright() as pw:
            browser = pw.chromium.launch()
            ctx = browser.new_context(viewport={"width": 390, "height": 844}, device_scale_factor=3, is_mobile=True, has_touch=True, user_agent=IPHONE_UA,
                                      ignore_https_errors=True, locale="en-US", color_scheme="dark")
            page = ctx.new_page()
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            cdp = ctx.new_cdp_session(page)

            def shot(name):
                path = os.path.join(OUT, f"{name}.png")
                time.sleep(0.4)
                page.screenshot(path=path)
                SHOTS.append(path)

            def text():
                return page.evaluate("() => document.querySelector('[data-lock-screen]')?.innerText ?? ''")

            # Pairing, as a person does it with no camera: the link pasted, the name, the code typed on the computer.
            page.goto(f"https://localhost:{PORT}/")
            page.wait_for_selector("[data-stay-in-browser], [data-scan]", timeout=20000)
            if page.locator("[data-stay-in-browser]").count():
                page.click("[data-stay-in-browser]")
            page.click("[data-scan-start]")
            link = d.call("mobile.pair_start")["url"].replace(f"https://127.0.0.1:{PORT}/", f"https://localhost:{PORT}/")
            page.wait_for_selector("[data-paste]")
            page.fill("[data-paste]", link)
            page.click("[data-paste-go]")
            page.wait_for_selector("[data-pair-name], .card input.field")
            page.fill("[data-pair-name], .card input.field", "Second iPhone")
            page.click("[data-pair-go], .card .btn.primary")
            code = page.wait_for_selector("[data-pair-code]").text_content()
            key_seen = page.text_content("[data-pair-key]")
            request = ps.pending_request(d, "Second iPhone")
            d.call("mobile.approve", {"id": request["id"], "allow": True, "code": code, "permission": "write"})
            device = next(x for x in d.call("mobile.status")["devices"] if x["name"] == "Second iPhone")
            dev = device["id"]

            check("right after pairing, the passkey is step 2 of 2 with the window's countdown", wait_for(lambda: face(page) == "enrol")
                  and "Step 2 of 2" in text() and wait_for(lambda: page.locator("[data-lock-countdown]").count() > 0, 5), text())
            shot("01-step2-enrol")

            # The five minutes go by (a restart forgets the window just the same): the phone is held at the lock.
            d.restart()
            check("with the window gone, the phone offers to ask the computer", wait_for(lambda: face(page) == "desktop", 40)
                  and page.locator("[data-lock-ask]").count() == 1, f"{face(page)}: {text()}")
            check("…still as the pairing's second step", "Step 2 of 2" in text(), text())
            shot("02-step2-ask")
            page.reload()
            check("later (a reload), the same state in a short title and one sentence, with the way out", wait_for(lambda: face(page) == "desktop", 30)
                  and page.locator("[data-lock-ask]").count() == 1 and page.locator("[data-lock-repair]").count() == 1 and "Step 2" not in text(), text())
            shot("03-desktop-ask")

            # Ask.
            page.click("[data-lock-ask]")
            check("asking shows the phone waiting for the computer, with Cancel", wait_for(lambda: page.locator("[data-lock-asked]").count() > 0)
                  and page.locator("[data-lock-cancel]").count() == 1 and "Waiting for your computer" in text(), text())
            shot("04-waiting")
            asks = d.call("mobile.status").get("lock_asks", [])
            check("the desktop hears the request by the phone's name", [a["name"] for a in asks] == ["Second iPhone"], str(asks))
            shown = page.evaluate("() => document.querySelector('[data-lock-fingerprint]')?.textContent ?? ''")
            check("the phone and the desktop show the same key, as pairing did", bool(shown) and shown == key_seen == (asks[0].get("fingerprint") if asks else None)
                  and "only if it shows this same key" in text(), f"phone {shown!r}, at pairing {key_seen!r}, desktop {asks}")
            st = next(x for x in d.call("mobile.status")["devices"] if x["id"] == dev)
            check("asking opened nothing", st["lock_reset"] is False and st["unlocked"] is False and st["passkey"] is False, str(st))
            check("it is audited as lock_asked", len(audit(d, "lock_asked")) == 1)

            # Cancel, then straight away again: refused for half a minute, said in one line.
            page.click("[data-lock-cancel]")
            check("Cancel takes it back on the computer too", wait_for(lambda: not d.call("mobile.status").get("lock_asks")) and len(audit(d, "lock_ask_cancelled")) == 1)
            wait_for(lambda: page.locator("[data-lock-ask]").count() == 1)
            page.click("[data-lock-ask]")
            check("asking again at once is refused in one line", wait_for(lambda: page.locator("[data-lock-error]").count() > 0)
                  and "moment ago" in page.inner_text("[data-lock-error]") and not d.call("mobile.status").get("lock_asks"), text())
            shot("05-too-soon")
            time.sleep(31)
            page.click("[data-lock-ask]")
            check("half a minute on, it may ask again", wait_for(lambda: page.locator("[data-lock-asked]").count() > 0) and len(d.call("mobile.status").get("lock_asks", [])) == 1, text())

            # Not now on the desktop: the phone hears and may ask again later.
            d.call("mobile.lock_ask_dismiss", {"id": dev})
            check("Not now on the desktop ends it, and the phone hears", wait_for(lambda: page.locator("[data-lock-asked]").count() == 0 and page.locator("[data-lock-ask]").count() == 1)
                  and len(audit(d, "lock_ask_dismissed")) == 1, text())
            time.sleep(31)
            page.click("[data-lock-ask]")
            wait_for(lambda: page.locator("[data-lock-asked]").count() > 0)

            # Allow on the desktop: the verified reset. The phone goes straight to Face ID with the window's countdown.
            check("Allow is the verified reset", d.call("mobile.reset_lock", {"id": dev}) is True)
            check("the phone moves to the Face ID step by itself, with a countdown", wait_for(lambda: face(page) == "enrol")
                  and page.locator("[data-lock-go]").count() == 1 and "left to set it up" in text(), text())
            check("the request is answered", not d.call("mobile.status").get("lock_asks") and "the phone asked" in audit(d, "lock_reset")[0]["summary"])
            shot("06-allowed-faceid")
            cdp.send("WebAuthn.enable", {"enableUI": False})
            cdp.send("WebAuthn.addVirtualAuthenticator", {"options": {"protocol": "ctap2", "transport": "internal", "hasResidentKey": True, "hasUserVerification": True,
                                                                      "isUserVerified": True, "automaticPresenceSimulation": True}})
            page.click("[data-lock-go]")
            check("Face ID sets up the passkey and the app opens", wait_for(lambda: page.locator("[data-lock-screen]").count() == 0, 20), text())
            st = next(x for x in d.call("mobile.status")["devices"] if x["id"] == dev)
            check("the computer holds the passkey", st["passkey"] is True and len(audit(d, "lock_enrol")) == 1, str(st))
            shot("07-open")

            # Locked again later (a reload): Unlock stays the main button, and asking the computer is the quieter second way.
            page.reload()
            check("locked again, Unlock is the main button with the ask as a second way", wait_for(lambda: face(page) == "unlock", 30)
                  and page.locator("[data-lock-go]").count() == 1 and page.locator(".lock-second[data-lock-ask]").count() == 1, text())
            shot("08-unlock")
            page.click("[data-lock-go]")
            check("the passkey unlocks as before", wait_for(lambda: page.locator("[data-lock-screen]").count() == 0, 20), text())
            check("no page errors", not errors, str(errors[:3]))
            browser.close()
    finally:
        d.stop()
    print("screenshots:")
    for p in SHOTS:
        print("  " + p)
    print(f"{len(FAILED)} failed" if FAILED else "all passed")
    sys.exit(1 if FAILED else 0)


main()
