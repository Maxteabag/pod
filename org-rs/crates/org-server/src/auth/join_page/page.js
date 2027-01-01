
"use strict";
const part = (id) => document.getElementById(id);
let invitation = "";

function read() {
  const given = new URLSearchParams(location.hash.slice(1));
  // The code is good for whoever has it, so it does not stay where others see the address.
  history.replaceState(null, "", location.pathname);
  const code = given.get("code");
  const fields = { org_id: given.get("org_id"), code, url: location.origin };
  const named = Object.keys(fields).filter((name) => fields[name]);
  const query = named.map((name) => name + "=" + encodeURIComponent(fields[name])).join("&");
  invitation = code ? "pod://org-join?" + query : "";
  if (code) part("open").href = invitation;
  part("invited").hidden = !code;
  part("none").hidden = Boolean(code);
  // Whoever has no script, or one that fails before this, goes on reading how to do it by hand.
  part("by-hand").hidden = true;
  part("text").hidden = true;
  part("said").textContent = "";
}

part("copy").addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(invitation);
    part("said").textContent = "Copied.";
  } catch {
    // The browser inside a mail program may not let a page copy anything.
    const text = part("text");
    text.value = invitation;
    text.hidden = false;
    text.select();
    part("said").textContent = "Copy this text:";
  }
});
// Another invitation that is opened in the same window does not load the page again.
addEventListener("hashchange", read);
read();
