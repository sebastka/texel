// A page left open while the server got a new version asks for files that are
// gone (they are named by their content). When something fails, this looks
// whether that is why, and says so: the page is not reloaded by itself, a
// game or a room may be under way. For the page only, not the workers.

import { h } from "./dom";

/** This page's main script: another name in each version. */
const MAIN = document.querySelector<HTMLScriptElement>('script[type="module"][src*="/assets/"]')?.src;
/** How long an answer holds, in ms: errors come in bursts. */
const HOLDS = 10_000;

let asked = -Infinity;
let told = false;

/** Something failed: offers to reload the page if it is an old one. */
export async function checkUpdated() {
  if (!MAIN || told || performance.now() - asked < HOLDS) return;
  asked = performance.now();
  const r = await fetch(MAIN, { method: "HEAD", cache: "no-store" }).catch(() => null);
  // (No answer, or a proxy's error: that tells nothing. Servers before D329
  // answered with the page.)
  const gone = r?.status === 404 || (r?.ok && r.headers.get("content-type")?.startsWith("text/html"));
  if (!gone || told) return;
  told = true;
  const bar = h(
    "div.updated",
    { role: "alert" },
    h("span", {}, "Texel was updated. Reload the page to play."),
    h("button.button.small-button", { type: "button", onclick: () => location.reload() }, "Reload"),
  );
  // (In full screen, only what is inside it shows.)
  (document.fullscreenElement ?? document.body).append(bar);
  document.addEventListener("fullscreenchange", () => (document.fullscreenElement ?? document.body).append(bar));
}
