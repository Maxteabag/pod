"""Interactive protocol over SSH stdin. Only the fresh CLI sees OAuth credentials."""

import json
import os
import re
import subprocess as sp
import time
from pathlib import Path
from urllib.parse import urlsplit


def request(kind):
    print(json.dumps({"login": kind}), flush=True)
    value = json.loads(input())
    if not isinstance(value, str) or not value:
        raise RuntimeError(kind + " login input unavailable")
    return value


def login():
    from playwright.sync_api import sync_playwright

    home = Path.home()
    home.mkdir(mode=0o700)
    os.environ["CODEX_HOME"] = str(home / ".codex")
    (home / ".codex").mkdir(mode=0o700)
    auth = home / ".codex/auth.json"
    with sp.Popen(
        ["codex", "-c", 'cli_auth_credentials_store="file"', "login"],
        stdin=sp.DEVNULL,
        stdout=sp.PIPE,
        stderr=sp.STDOUT,
        text=True,
    ) as cli:
        try:
            for line in cli.stdout:
                link = re.search(
                    r"https://auth\.openai\.com/oauth/authorize\?[^\s\x1b]+", line
                )
                if link:
                    break
            else:
                raise RuntimeError("CLI authorization unavailable")
            with sync_playwright() as browser:
                # Use the container's private virtual display. Nothing here
                # sees a desktop display, existing browser session or profile.
                context = browser.chromium.launch_persistent_context(
                    user_data_dir=str(home / "browser"),
                    executable_path="/opt/browser/chrome",
                    headless=False,
                    args=["--disable-dev-shm-usage"],
                    timeout=150000,
                )
                page = context.new_page()
                response = page.goto(
                    link[0], wait_until="domcontentloaded", timeout=90000
                )
                stage = "initial HTTP " + str(
                    response.status if response else "unknown"
                )
                sent = set()
                deadline = time.monotonic() + 120
                while not auth.exists() and time.monotonic() < deadline:
                    page.wait_for_timeout(500)
                    url = urlsplit(page.url)
                    if page.locator(
                        "iframe[src*='challenges.cloudflare.com']"
                    ).count() or ("just a moment" in page.title().lower()):
                        stage = "browser verification"
                        continue
                    if (url.scheme, url.netloc) != ("https", "auth.openai.com"):
                        stage = "redirect"
                        continue
                    # Only request a fresh email code after identifying this
                    # account. Hidden inputs can precede the visible code field.
                    alternative = page.get_by_role(
                        "button",
                        name=re.compile(
                            r"one.time code|code instead|send code", re.IGNORECASE
                        ),
                    ).first
                    if (
                        "email" in sent
                        and "alternative" not in sent
                        and alternative.is_visible()
                    ):
                        alternative.click()
                        sent.add("alternative")
                        stage = "email verification"
                        continue
                    for kind, selector in (
                        (
                            "email",
                            "input[name=email],input[type=email],input[name=username]",
                        ),
                        ("password", "input[type=password]"),
                        (
                            "totp" if "mfa" in url.path else "otp",
                            (
                                "input[autocomplete=one-time-code],input[name=code],"
                                "input[inputmode=numeric],input[placeholder*='code' i]"
                            ),
                        ),
                    ):
                        if kind == "password" and "alternative" in sent:
                            continue
                        field = page.locator(selector).filter(visible=True).first
                        if kind not in sent and field.is_visible():
                            value = request(kind)
                            if not page.url.startswith("https://auth.openai.com/"):
                                raise RuntimeError("login origin changed")
                            field.fill(value)
                            submit = page.get_by_role(
                                "button",
                                name=re.compile(
                                    r"^(Continue|Verify|Sign in)$", re.IGNORECASE
                                ),
                            ).first
                            if submit.is_visible():
                                submit.click()
                            else:
                                field.press("Enter")
                            sent.add(kind)
                            stage = kind + " submitted"
                            break
                    else:
                        if "consent" in url.path:
                            stage = "CLI consent"
                            button = page.get_by_role(
                                "button",
                                name=re.compile(
                                    "^(Continue|Allow|Authorize|Confirm|Sign in)$",
                                    re.IGNORECASE,
                                ),
                            ).first
                            if button.is_visible():
                                button.click()
                if not auth.exists():
                    raise RuntimeError("sign-in incomplete at " + stage)
            if (
                cli.wait(timeout=15)
                or json.loads(auth.read_bytes())["auth_mode"] != "chatgpt"
            ):
                raise RuntimeError("subscription login required")
        finally:
            if cli.poll() is None:
                cli.kill()
