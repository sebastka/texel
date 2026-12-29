// The page's footer: the desktop app for this computer, when there is one,
// and the build the page comes from: the commit, linked to the repository
// (both set by scripts/build-env.sh).

import { h } from "./dom";

/** What browsers say of the computer, where they do (Chromium). */
interface UserAgentData {
  platform: string;
  mobile: boolean;
  getHighEntropyValues(hints: string[]): Promise<{ architecture?: string; bitness?: string }>;
}

/** This computer's processor, among those the desktop app is published for
 * (.github/workflows/ci.yaml): Linux's, for now. Null: no app for it. */
async function appFor(): Promise<"x86-64" | "ARM64" | null> {
  const data = (navigator as Navigator & { userAgentData?: UserAgentData }).userAgentData;
  // Android and ChromeOS call themselves Linux as well.
  const linux = data?.platform ? data.platform === "Linux" && !data.mobile : /Linux/.test(navigator.userAgent) && !/Android|CrOS|Mobile/.test(navigator.userAgent);
  if (!linux) return null;
  // Chromium's user agent says x86_64 whatever the processor is.
  const { architecture, bitness } = (await data?.getHighEntropyValues(["architecture", "bitness"]).catch(() => null)) ?? {};
  if (architecture) return bitness !== "64" ? null : architecture === "arm" ? "ARM64" : architecture === "x86" ? "x86-64" : null;
  if (/aarch64|arm64/i.test(navigator.userAgent)) return "ARM64";
  return /x86_64|x64|amd64/i.test(navigator.userAgent) ? "x86-64" : null;
}

export function showBuild(footer: HTMLElement) {
  const commit = String(import.meta.env.VITE_COMMIT ?? "");
  const repository = String(import.meta.env.VITE_REPOSITORY ?? "");
  const app = h("p", { hidden: true });
  const build = h("p", {});
  footer.replaceChildren(app, build);
  void appFor().then((processor) => {
    if (!processor || !repository) return;
    // The release's page says how to install it.
    app.append(
      "Texel is also a desktop app: ",
      h("a.external", { href: `${repository}/releases/tag/edge`, target: "_blank", rel: "noreferrer" }, `get it for Linux, ${processor}`),
      " (KDE, installed with Nix)",
    );
    app.hidden = false;
  });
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
