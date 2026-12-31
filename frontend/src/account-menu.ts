// The header's avatar: the user's initials on a colour of their own, and,
// on click, a menu with their account and signing out.

import type { User } from "./api";
import { h } from "./dom";
import { dropdown } from "./menu";

/** Colours of avatars: `.avatar-c0` to `.avatar-c7` in style.css. */
const COLOURS = 8;

/** One or two letters: the first letters of the name's first and last
 * words ("Ada Lovelace" → "AL", "Ada" → "A"); letters, not code units, so
 * accented and non-Latin names work. An e-mail address's domain says
 * nothing about the person: only its local part counts. */
export function initials(name: string): string {
  const letter = /\p{L}|\p{N}/u;
  const words = name
    .split("@")[0]!
    .split(/[\s._-]+/u)
    .filter((w) => letter.test(w));
  const first = (w: string | undefined) => (w ? (Array.from(w).find((c) => letter.test(c)) ?? "") : "");
  const head = first(words[0]);
  const tail = words.length > 1 ? first(words[words.length - 1]) : "";
  return (head + tail).toLocaleUpperCase() || "?";
}

/** A user's colour: a hash (FNV-1a) of their id, the same everywhere and
 * whatever their name becomes. */
export function avatarColour(user: Pick<User, "id">): number {
  let h = 0x811c9dc5;
  for (const c of `user-${user.id}`) {
    h ^= c.codePointAt(0) ?? 0;
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h % COLOURS;
}

/** The user's picture, else (or if it fails to load) their initials. */
export function avatar(user: Pick<User, "id" | "name" | "avatar">, size: "small" | "large" = "small"): HTMLElement {
  const letters = () =>
    h(
      `span.avatar.avatar-${size}.avatar-c${avatarColour(user)}`,
      { role: "img", "aria-label": user.name },
      h("span", { "aria-hidden": "true" }, initials(user.name)),
    );
  if (!user.avatar) return letters();
  const img = h(`img.avatar.avatar-${size}.avatar-picture`, { src: user.avatar, alt: user.name, decoding: "async" });
  img.addEventListener("error", () => img.replaceWith(letters()), { once: true });
  return img;
}

/** The avatar button and its menu. */
export function accountMenu(user: User, signOut: () => void): HTMLElement {
  let close: (focusButton: boolean) => void = () => undefined;
  const button = h(
    "button.avatar-button",
    {
      "aria-label": `Account: ${user.name}`,
      title: user.name,
    },
    avatar(user),
  );
  const entry = (label: string, run: () => void) =>
    h(
      "button.menu-entry",
      {
        type: "button",
        role: "menuitem",
        tabIndex: -1,
        onclick: () => {
          close(false);
          run();
        },
      },
      label,
    );
  const detail = user.email ?? (user.oidc ? "Single sign-on" : null);
  const menu = h(
    "div.account-menu",
    { "aria-label": "Account" },
    h(
      "div.account-head",
      { role: "none" },
      h("strong", {}, user.name),
      detail ? h("span.muted.small", {}, detail) : null,
      user.role === "admin" ? h("span.badge.accent", {}, "Administrator") : null,
    ),
    entry("Your account", () => (location.hash = "#/account")),
    entry("Memory cards", () => (location.hash = "#/cards")),
    user.role === "admin" ? entry("Admin", () => (location.hash = "#/admin")) : null,
    entry("Sign out", signOut),
  );
  const made = dropdown("account", button, menu);
  close = made.close;
  return made.root;
}
