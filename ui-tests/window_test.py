"""Drives the real app through its window, against the demo servers.

Needs: pip install playwright. Start the app first, then run this:
    tools\\demo.ps1 -Fresh -DebugPort 9333
    python ui-tests/window_test.py [folder for screenshots]
"""
import os, re, smtplib, sys, time, traceback
from email.message import EmailMessage
from pathlib import Path
from playwright.sync_api import sync_playwright

SHOTS = Path(sys.argv[1]) if len(sys.argv) > 1 else None
HOME = Path(os.environ["TEMP"]) / "mail-demo"
pw = sync_playwright().start()
browser = pw.chromium.connect_over_cdp("http://127.0.0.1:9333")
problems = []


def pages(): return browser.contexts[0].pages
def wait(what, test, seconds=8):
    end = time.time() + seconds
    while time.time() < end:
        try:
            r = test()
            if r: return r
        except Exception as e: last = e
        m.wait_for_timeout(50)  # also lets Playwright notice new windows
    raise AssertionError(f"waited {seconds} s for: {what}")


m = next(p for p in pages() if "compose" not in p.url)
def watch(p):
    p.emulate_media(color_scheme="null")  # Playwright forces light mode otherwise
    p.set_default_timeout(6000)
    p.on("pageerror", lambda e: problems.append(str(e)))
    p.on("console", lambda c: problems.append(c.text) if c.type == "error" and "Blocked script execution" not in c.text and "Content Security Policy directive: \"img-src" not in c.text else None)
watch(m)
browser.contexts[0].on("page", watch)


def shot(name, p=None):
    if SHOTS: (p or m).screenshot(path=str(SHOTS / f"{name}.png"), timeout=9000)
def composer():
    ready = "!!window.draft && document.querySelectorAll('#head .line').length >= 4"
    return wait("a composer window", lambda: next((p for p in pages() if "compose" in p.url and p.evaluate(ready)), None))
def closed(): wait("the composer to close", lambda: not [p for p in pages() if "compose" in p.url])
def rows(): return m.evaluate("mail.list.getTotal()")
def row(text): return m.locator(".row", has_text=text).first
def toast(text): wait(f"toast “{text}”", lambda: text in m.inner_text("#toast") and m.evaluate("document.querySelector('#toast').classList.contains('show')"))
def side(text): return m.locator(".fo", has_text=text)
def go(text, nth=0): side(text).nth(nth).click(); m.wait_for_timeout(250)
def key(k): m.keyboard.press(k)
def deliver(subject, body="Hello from the test.", sender="Test Sender <sender@test.example>"):
    e = EmailMessage()
    e["From"], e["To"], e["Subject"], e["Message-ID"] = sender, "alex@home.example", subject, f"<{time.time()}@test>"
    e.set_content(body)
    s = smtplib.SMTP("127.0.0.1", 11025); s.login("alex@home.example", "demo"); s.send_message(e, from_addr="alex@home.example"); s.quit()


tests = []
def test(f): tests.append(f); return f

@test
def list_and_reading():
    go("All Inboxes")
    wait("messages", lambda: rows() > 50)
    row("Cabin weekend").click()
    wait("conversation", lambda: m.locator(".msg").count() == 4)
    body = m.frame_locator(".msg iframe").first
    assert "Perfect, then I bring" in body.locator("body").inner_text()
    assert not body.locator("blockquote").is_visible(), "quoted text is folded"
    m.click(".more"); assert body.locator("blockquote").is_visible()
    m.locator(".msg.closed").last.click()
    wait("older message", lambda: m.locator(".msg iframe").count() == 2)
    wait("marked as read", lambda: row("Cabin weekend").locator(".dot").count() == 0)
    shot("conversation")

@test
def keyboard_in_list():
    m.locator("#rows").focus(); key("Home"); key("ArrowDown"); key("ArrowDown")
    assert m.evaluate("mail.list.sel.focus") == 2
    key("Shift+ArrowDown"); key("Shift+ArrowDown")
    wait("3 selected", lambda: m.evaluate("mail.list.sel.size") == 3)
    assert "3 conversations selected" in m.inner_text("#thread")
    key("Control+a")
    wait("all selected", lambda: m.evaluate("mail.list.sel.size") == rows())
    key("End"); wait("last row", lambda: m.evaluate("mail.list.sel.focus") == rows() - 1)
    key("Home")

@test
def keys_work_after_clicking_into_a_message():
    row("Homepage draft").click()
    m.frame_locator(".msg iframe").first.locator("body").click()
    key("ArrowDown")  # belongs to the message, not to the list
    key("u"); wait("unread again", lambda: row("Homepage draft").locator(".dot").count() == 1)
    key("u"); wait("read", lambda: row("Homepage draft").locator(".dot").count() == 0)

@test
def archive_and_undo():
    n = rows(); row("2 books are due").click(); key("e")
    wait("archived", lambda: rows() == n - 1); toast("moved to Archive")
    assert m.evaluate("mail.list.sel.size") == 1, "the next message is selected"
    key("Control+z"); wait("undone", lambda: rows() == n)
    row("2 books are due").click(); key("Delete"); wait("in trash", lambda: rows() == n - 1)
    m.click("#toast button"); wait("undone by button", lambda: rows() == n)

@test
def flag():
    row("Nightly build").click(); key("l"); wait("flag", lambda: row("Nightly build").locator(".fl").count() == 1)
    go("Flagged"); wait("in Flagged", lambda: row("Nightly build").count() == 1)
    row("Nightly build").click(); m.click("#t-flag"); wait("gone from Flagged", lambda: row("Nightly build").count() == 0)
    go("All Inboxes")

@test
def drag_to_folder():
    n = rows(); row("That song").drag_to(side("Family").first); wait("moved", lambda: rows() == n - 1)
    go("Family"); wait("arrived", lambda: row("That song").count() == 1); shot("folder")
    go("All Inboxes"); key("Control+z"); wait("undone", lambda: rows() == n)

@test
def filter_and_search():
    m.click("#filter"); m.locator(".mi", has_text="Flagged Only").click(); wait("filtered", lambda: 0 < rows() < 10)
    m.click("#filter"); m.locator(".mi", has_text="Flagged Only").click(); wait("all", lambda: rows() > 50)
    key("Control+f"); m.keyboard.type("roof overhang"); wait("found", lambda: rows() == 1); shot("search")
    assert "Search Results" == m.inner_text("#title")
    m.fill(".search input", "from:henrik"); wait("found", lambda: rows() == 1)
    m.fill(".search input", "zzzz"); wait("nothing", lambda: "No Results" in m.inner_text("#rows"))
    key("Escape"); wait("back", lambda: rows() > 50)

@test
def new_mail_arrives():
    n = rows(); row("Homepage draft").click(); key("ArrowDown")
    selected = m.evaluate("mail.list.sel.single()")
    deliver("Instant delivery"); start = time.time()
    wait("new mail", lambda: rows() == n + 1); print(f"   new mail shown after {time.time() - start:.2f} s")
    assert m.evaluate("mail.list.sel.single()") == selected, "selection stays"
    assert row("Instant delivery").locator(".dot").count() == 1
    row("Instant delivery").click(); key("Delete"); wait("deleted", lambda: rows() == n)

@test
def write_and_send():
    key("Control+n"); c = composer(); to = c.locator(".tokens input").first; c.wait_for_timeout(300)
    assert c.locator("#send").is_disabled()
    to.press_sequentially("maya", delay=20); wait("suggestion", lambda: c.locator(".menu .mi", has_text="maya@lindqvist.example").count() == 1)
    shot("suggest", c); to.press("Enter"); assert c.locator(".token").inner_text() == "Maya Lindqvist"
    to.press_sequentially("alex@home.example,"); assert c.locator(".token").count() == 2
    c.get_by_label("Subject").fill("Window test ✓"); wait("window title", lambda: True)
    c.get_by_label("Subject").press("Enter"); c.keyboard.type("Hello "); c.keyboard.press("Control+b"); c.keyboard.type("bold"); c.keyboard.press("Control+b"); c.keyboard.type(" world.")
    written = lambda: c.evaluate("draft.collect().html").replace("&nbsp;", " ")
    assert "Hello <b>bold</b> world." in written(), written()
    assert c.evaluate("draft.cleanPaste('<style>x</style><p style=\"color:red\" onclick=x><font face=a>Hi <a href=\"javascript:x\">there</a><a href=\"https://a.b/\">link</a></font></p><script>1</script><img src=x>')") == '<p>Hi there<a href="https://a.b/">link</a></p>'
    shot("compose", c); c.keyboard.press("Control+Enter"); closed(); toast("Sending message")
    m.click("#toast button"); c = composer(); c.wait_for_timeout(300)  # Undo Send
    assert "Hello <b>bold</b> world." in written() and c.locator(".token").count() == 2
    c.click("#send"); closed(); wait("received", lambda: row("Window test ✓").count() == 1, 20)
    go("Sent"); wait("in Sent", lambda: row("Window test ✓").count() == 1); go("All Inboxes")

@test
def reply_forward():
    row("The old photo album").click(); wait("shown", lambda: m.locator(".msg").count() == 1); key("Control+r"); c = composer(); c.wait_for_timeout(400)
    d = c.evaluate("draft.collect()"); assert d["subject"] == "Re: The old photo album" and d["to"][0]["email"] == "henrik@lindqvist.example"
    assert "red canoe" in d["html"] and "wrote:" in d["html"] and 'class="signature"' in d["html"]
    c.keyboard.type("Great!"); assert c.evaluate("draft.collect().html").startswith("Great!") or "Great!" in c.evaluate("draft.collect().html")[:60]
    shot("reply", c); c.evaluate("void draft.closeWindow()"); c.locator(".sheet .danger").click(); closed()
    row("Garden house").click(); key("Control+Shift+f"); c = composer(); c.wait_for_timeout(400)
    assert len(c.evaluate("draft.collect().files")) == 3 and c.locator(".file").count() == 3
    assert wait("inline picture", lambda: c.evaluate("[...document.querySelector('#editor').contentDocument.images].some(i => i.naturalWidth > 0)"))
    shot("forward", c); c.evaluate("void draft.closeWindow()"); closed()

@test
def drafts():
    n = int(side("Drafts").first.locator(".n").inner_text()); key("Control+n"); c = composer(); c.wait_for_timeout(300)
    c.get_by_label("Subject").fill("Unfinished thoughts"); c.evaluate("void draft.closeWindow()"); c.locator(".sheet .primary").click(); closed()
    wait("draft counted", lambda: side("Drafts").first.locator(".n").inner_text() == str(n + 1))
    go("Drafts"); row("Unfinished thoughts").dblclick(); c = composer(); c.wait_for_timeout(300); assert c.get_by_label("Subject").input_value() == "Unfinished thoughts"
    c.get_by_label("Subject").fill("Finished thoughts"); c.evaluate("void draft.closeWindow()"); c.locator(".sheet .primary").click(); closed()
    wait("replaced", lambda: row("Finished thoughts").count() == 1 and row("Unfinished thoughts").count() == 0)
    row("Finished thoughts").click(); key("Delete"); wait("gone", lambda: row("Finished thoughts").count() == 0); go("All Inboxes")

@test
def palette():
    key("Control+k"); m.keyboard.type("gardenh"); m.wait_for_timeout(100); shot("palette"); key("Enter"); wait("folder", lambda: "Garden House" in m.inner_text("#title"))
    key("Control+1"); wait("inbox", lambda: "All Inboxes" == m.inner_text("#title"))

@test
def menus():
    row("Appointment confirmed").click(button="right"); wait("menu", lambda: m.locator(".menu .mi").count() > 6); shot("menu"); key("Escape")
    m.click("#t-move"); wait("folders", lambda: m.locator(".menu .mi", has_text="Garden House").count() == 1); shot("move"); key("Escape")

@test
def settings_and_file():
    key("Control+,"); m.wait_for_timeout(300); shot("settings"); m.locator(".opt", has_text="Appearance").locator("select").select_option("dark")
    wait("saved", lambda: 'theme = "dark"' in (HOME / "settings.toml").read_text("utf8")); wait("dark", lambda: m.evaluate("matchMedia('(prefers-color-scheme: dark)').matches")); shot("settings-dark")
    m.locator(".tabs button", has_text="Accounts").click(); shot("accounts"); key("Escape"); m.wait_for_timeout(200)
    row("Cabin weekend").click(); m.wait_for_timeout(500); shot("dark"); row("Seven soups").click(); m.wait_for_timeout(500); shot("dark-newsletter")
    f = HOME / "settings.toml"; text = f.read_text("utf8"); f.write_text(text.replace('"dark"', '"light"') + "\n", "utf8")
    wait("live reload", lambda: not m.evaluate("matchMedia('(prefers-color-scheme: dark)').matches"), 5)
    good = f.read_text("utf8"); f.write_text(good + "\n[broken", "utf8"); wait("warning", lambda: "mistake" in m.inner_text("#problem"), 5); shot("broken")
    f.write_text(good, "utf8"); wait("warning gone", lambda: m.inner_text("#problem") == "", 5)

@test
def account_form():
    key("Control+,"); m.locator(".tabs button", has_text="Accounts").click(); m.locator(".btn", has_text="Add Account").click(); m.wait_for_timeout(250); shot("providers")
    m.locator(".providers button", has_text="Google").click(); m.fill("input[type=email]", "someone@gmail.com"); m.keyboard.press("Tab")
    wait("hint", lambda: "Create app password" in m.inner_text(".sheet")); m.wait_for_timeout(250); shot("signin"); key("Escape")

@test
def erase():
    go("Trash", 0); n = rows(); assert n > 0; m.locator("#rows").focus(); key("Home"); m.wait_for_timeout(200); key("Delete"); m.locator(".sheet .primary").click(); wait("erased", lambda: rows() == n - 1); go("All Inboxes")


only = sys.argv[2:] if len(sys.argv) > 2 else None
failed = 0
for t in tests:
    if only and t.__name__ not in only: continue
    try: t(); print("ok  ", t.__name__, flush=True)
    except BaseException:
        failed += 1; print("FAIL", t.__name__, flush=True); traceback.print_exc()
        try:
            shot("failed-" + t.__name__)
            for p in pages():
                if "compose" in p.url: p.evaluate("window.__TAURI__.window.getCurrentWindow().destroy()")
            for _ in range(3): key("Escape")
            go("All Inboxes")
        except BaseException as e: print("   cleanup:", e)
print("script errors:", problems)
print(f"{failed} failed", flush=True)
os._exit(1 if failed or problems else 0)
