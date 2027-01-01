"""Opens the page of an invitation in a real browser: one tap leads into the app, copying copies,
nothing opens by itself, and nothing in a link becomes a part of the page.

    uv run --with playwright python org-rs/tests/join_page.py http://127.0.0.1:8789 [--out DIR]

The address is that of a running server. DIR gets pictures of the page, on a phone, light and dark.
"""
import argparse
import os
from urllib.parse import parse_qs, quote, urlsplit

from playwright.sync_api import sync_playwright

CODE = "code_marker"
ODD = ["\"><img src=x onerror=alert(1)>", "'-alert(1)-'", "javascript:alert(1)", "a&url=https://evil.test", "å +/?#%"]
PHONE = {"viewport": {"width": 390, "height": 760}, "device_scale_factor": 2, "has_touch": True, "is_mobile": True}


class Visit:
    """A page that is open, what it asked the network for, and where it wanted to go."""

    def __init__(self, browser, address, fragment, script=True, clipboard=True, **more):
        self.context = browser.new_context(java_script_enabled=script, **{**PHONE, **more})
        self.context.grant_permissions(["clipboard-read", "clipboard-write"])
        if not clipboard:
            self.context.add_init_script("Object.defineProperty(navigator, 'clipboard', {value: undefined})")
        self.page = self.context.new_page()
        self.asked, self.went, self.said = [], [], []
        self.page.on("request", lambda request: self.asked.append(request.url))
        self.page.on("dialog", lambda dialog: (self.said.append(dialog.message), dialog.dismiss()))
        devtools = self.context.new_cdp_session(self.page)
        devtools.send("Page.enable")
        devtools.on("Page.frameRequestedNavigation", lambda event: self.went.append(event["url"]))
        self.page.goto(f"{address}/join{fragment}")
        self.page.wait_for_timeout(300)

    def fields(self):
        link = self.page.get_by_role("link", name="Open in Pod").get_attribute("href")
        assert link.startswith("pod://org-join?"), link
        return parse_qs(urlsplit(link).query, keep_blank_values=True, strict_parsing=True)


def check(browser, address, out):
    fragment = f"#org_id=org_example&code={CODE}"
    invitation = {"org_id": ["org_example"], "code": [CODE], "url": [address]}

    visit = Visit(browser, address, fragment)
    page = visit.page
    assert page.url == f"{address}/join", "the code stays in the address bar"
    assert CODE not in page.inner_text("body")
    assert visit.fields() == invitation
    page.wait_for_timeout(1000)
    assert visit.went == [], "something opened by itself"
    page.get_by_role("button", name="Copy invitation").tap()
    page.get_by_text("Copied.").wait_for()
    copied = page.evaluate("navigator.clipboard.readText()")
    page.get_by_role("link", name="Open in Pod").tap()
    page.wait_for_timeout(300)
    assert visit.went == [copied], visit.went
    assert parse_qs(urlsplit(copied).query) == invitation
    # Another one in the same window, and then the page again without any.
    page.evaluate("location.hash = 'code=code_other'")
    page.wait_for_timeout(100)
    assert visit.fields() == {"code": ["code_other"], "url": [address]}
    page.reload()
    page.get_by_text("This link has no invitation").wait_for()
    assert page.get_by_role("link").count() == 0 and page.get_by_role("button").count() == 0
    # Beside the tap it asked for nothing but itself, and never with the code.
    assert set(visit.asked) == {f"{address}/join", copied}, visit.asked
    print("an invitation: ok")

    visit = Visit(browser, address, fragment, clipboard=False)
    visit.page.get_by_role("button", name="Copy invitation").tap()
    text = visit.page.get_by_role("textbox", name="Your invitation")
    assert parse_qs(urlsplit(text.input_value()).query) == invitation
    chosen = visit.page.evaluate("getSelection().toString() || document.activeElement.value")
    assert chosen == text.input_value()
    if out:
        visit.page.screenshot(path=os.path.join(out, "copy-by-hand.png"))
    print("a browser that lets no page copy: ok")

    for odd in ODD:
        for field in ("org_id", "code"):
            values = {"org_id": "org_example", "code": CODE, field: odd}
            query = "&".join(f"{name}={quote(value, safe='')}" for name, value in values.items())
            visit = Visit(browser, address, f"#{query}")
            assert visit.fields() == {**{name: [value] for name, value in values.items()}, "url": [address]}
            assert visit.page.locator("img, iframe, form").count() == 0
            assert visit.said == [] and visit.went == [], (odd, visit.said, visit.went)
            visit.context.close()
    print("odd words in a link: ok")

    # A code that is sent to the server is nobody's to use any more.
    visit = Visit(browser, address, f"?org_id=org_example&code={CODE}")
    visit.page.get_by_text("This link has no invitation").wait_for()
    visit = Visit(browser, address, fragment, script=False)
    visit.page.get_by_text("Copy the link from your message and paste it in Pod").wait_for()
    assert visit.page.get_by_role("button").count() == 0
    print("no invitation, and no script: ok")

    for scheme in ("light", "dark") if out else ():
        visit = Visit(browser, address, fragment, color_scheme=scheme)
        visit.page.screenshot(path=os.path.join(out, f"{scheme}.png"))


def main():
    arguments = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    arguments.add_argument("address")
    arguments.add_argument("--out")
    arguments.add_argument("--chromium", default="/usr/bin/chromium")
    given = arguments.parse_args()
    if given.out:
        os.makedirs(given.out, exist_ok=True)
    with sync_playwright() as play:
        browser = play.chromium.launch(executable_path=given.chromium)
        check(browser, given.address.rstrip("/"), given.out)
        browser.close()


if __name__ == "__main__":
    main()
