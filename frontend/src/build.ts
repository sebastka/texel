// The page's footer: the desktop app for this computer, when there is one,
// and the build the page comes from: the commit, linked to the repository
// (both set by scripts/build-env.sh).

import { h } from "./dom";

/** Is there a desktop app for this computer (.github/workflows/ci.yaml)?
 * Linux only, for now. For which processor is not asked: Firefox says
 * x86_64 on every Linux, and the release has both. */
function hasApp(): boolean {
  // Android and ChromeOS call themselves Linux as well.
  return /Linux/.test(navigator.userAgent) && !/Android|CrOS|Mobile/.test(navigator.userAgent);
}

export function showBuild(footer: HTMLElement) {
  const commit = String(import.meta.env.VITE_COMMIT ?? "");
  const repository = String(import.meta.env.VITE_REPOSITORY ?? "");
  const app = h("p", { hidden: true });
  const build = h("p", {});
  footer.replaceChildren(app, build);
  if (repository && hasApp()) {
    // The release's page says how to install it.
    app.append(
      "Texel is also a desktop app: ",
      h("a.external", { href: `${repository}/releases/tag/edge`, target: "_blank", rel: "noreferrer" }, "get it for Linux"),
      " (x86-64 and ARM64; KDE, installed with Nix)",
    );
    app.hidden = false;
  }
  if (!commit) {
    build.append("Build: unknown");
    return;
  }
  build.append(
    "Build ",
    h("a.external.mono", { href: `${repository}/commit/${commit}`, target: "_blank", rel: "noreferrer" }, commit.slice(0, 7)),
    { changes: " with local changes", unknown: ", local changes unknown" }[String(import.meta.env.VITE_DIRTY ?? "")] ?? "",
  );
}
