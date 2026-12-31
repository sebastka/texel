// Signing in (with the OpenID Connect provider, or an e-mail address and a
// password), registering with an invitation token (or setting a new
// password with a reset token), and one's own account.

import { avatar } from "./account-menu";
import { ApiError, api } from "./api";
import { h } from "./dom";
import type { Shell } from "./main";
import { routeNames, type RouteResult, testConnections, verdict } from "./connection-test";
import { recordTest } from "./diagnostics";
import { type KeptDisc, keptDiscs, removeDiscs } from "./disc-store";
import { sizeText } from "./local-disc";
import { shownTitle } from "./meta";
import { platformName } from "./platforms";
import { setWebgpuAllowed, webgpuAllowed } from "./player";
import { applyTheme, THEMES, themeOf } from "./theme";

const MIN_PASSWORD = 10;

function message(e: unknown): string {
  return e instanceof ApiError ? e.message : String(e);
}

function errorLine() {
  const p = h("p.error", { hidden: true, role: "alert" });
  return {
    el: p,
    show: (text: string) => {
      p.textContent = text;
      p.hidden = false;
    },
    hide: () => (p.hidden = true),
  };
}

export function renderSignIn(shell: Shell, failure?: string) {
  const error = errorLine();
  if (failure) error.show(failure);
  const email = h("input", { type: "email", autocomplete: "username", required: true, "aria-label": "E-mail address" });
  const password = h("input", {
    type: "password",
    autocomplete: "current-password",
    required: true,
    "aria-label": "Password",
  });
  const submit = h("button.primary", { type: "submit" }, "Sign in");
  const form = h(
    "form.auth-form",
    {
      onsubmit: async (e: Event) => {
        e.preventDefault();
        error.hide();
        submit.disabled = true;
        try {
          // Back to the application's page, when it asked to sign in.
          const back = location.hash.startsWith("#/link/") ? location.hash : undefined;
          shell.signedIn(await api.login(email.value, password.value), back);
        } catch (err) {
          error.show(message(err));
          password.select();
        } finally {
          submit.disabled = false;
        }
      },
    },
    h("label", {}, "E-mail address", email),
    h("label", {}, "Password", password),
    submit,
  );
  const provider = h("div.auth-provider");
  const visitors = h("p.auth-visitors", { hidden: true });
  shell.app.replaceChildren(
    shell.header(null),
    h(
      "main.auth",
      {},
      h("h1", {}, "Sign in"),
      h("p.muted", {}, "Texel's games are for its members. Friends you play with can also join a room with its code, without an account (Join)."),
      provider,
      error.el,
      form,
      h("p.muted.small", {}, "Invited? ", h("a", { href: "/register" }, "Register with your invitation"), "."),
      visitors,
    ),
  );
  void api.authConfig().then(
    (c) => {
      if (c.visitors) {
        visitors.replaceChildren(
          h("a.button.ghost.wide-button", { href: "#/games/ps1" }, "Play without an account"),
          h("span.muted.small", {}, "Discs from your own computer; their saves stay in your browser."),
        );
        visitors.hidden = false;
      }
      if (!c.oidc) return;
      // Back to the page asked for, after the provider.
      const back = location.hash.startsWith("#/") && !location.hash.startsWith("#/signin") ? location.hash : "";
      provider.replaceChildren(
        h(
          "a.button.primary.wide-button",
          { href: `/auth/oidc/login?return=${encodeURIComponent(back)}` },
          `Sign in with ${c.oidc}`,
        ),
        h("p.muted.small.auth-or", {}, "or, invited, with your e-mail address:"),
      );
    },
    () => undefined,
  );
  if (!failure) email.focus();
}

/** `#/link/<port>/<challenge>/<state>/<computer>`: the desktop application
 * opened this page to be let in; it listens on this computer's `port`. */
export function renderLink(shell: Shell, [port = "", challenge = "", state = "", computer = ""]: string[]) {
  const error = errorLine();
  const to = Number(port);
  const valid = Number.isInteger(to) && to >= 1024 && to <= 65535 && /^[\w-]{43}$/.test(challenge) && /^[\w-]{1,64}$/.test(state);
  let name = "";
  try {
    name = decodeURIComponent(computer).slice(0, 64);
  } catch {
    // Only shown.
  }
  const answer = (q: Record<string, string>) => location.assign(`http://127.0.0.1:${to}/?${new URLSearchParams({ ...q, state })}`);
  const allow = h(
    "button.primary",
    {
      onclick: async () => {
        allow.disabled = true;
        error.hide();
        try {
          answer({ code: (await api.allowApp(challenge)).code });
        } catch (e) {
          error.show(message(e));
          allow.disabled = false;
        }
      },
    },
    "Let it in",
  );
  shell.app.replaceChildren(
    shell.header(null),
    h(
      "main.auth",
      {},
      h("h1", {}, "Texel on your computer"),
      ...(valid
        ? [
            h(
              "p",
              {},
              "The Texel application",
              ...(name ? [" on ", h("b", {}, name)] : []),
              ` asks to sign in as ${shell.me()?.name ?? "you"}: it will play this library's games, and read and change your memory cards and save states.`,
            ),
            h("p.muted", {}, "Let it in only if you just asked for it, in the application on this computer."),
            error.el,
            h("div.actions", {}, allow, h("button.ghost", { onclick: () => answer({ error: "refused" }) }, "Refuse")),
          ]
        : [h("p.error", { role: "alert" }, "This link is not one the application made: start again from its settings.")]),
    ),
  );
}

export function renderRegister(shell: Shell, initialToken: string) {
  const error = errorLine();
  const token = h("input.token-input", {
    value: initialToken,
    placeholder: "ABCDE-FGHJK-MNPQR-STUVW",
    autocomplete: "off",
    spellcheck: "false",
    required: true,
    "aria-label": "Invitation token",
  });
  const about = h("p.muted.small", { hidden: true });
  const email = h("input", { type: "email", autocomplete: "email", "aria-label": "E-mail address" });
  const name = h("input", { maxLength: 64, autocomplete: "nickname", "aria-label": "Name" });
  const password = h("input", {
    type: "password",
    autocomplete: "new-password",
    minLength: MIN_PASSWORD,
    required: true,
    "aria-label": "Password",
  });
  const again = h("input", { type: "password", autocomplete: "new-password", required: true, "aria-label": "Password again" });
  const emailRow = h("label", {}, "E-mail address (you sign in with it)", email);
  const nameRow = h("label", {}, "Name (others see it)", name);
  const submit = h("button.primary", { type: "submit" }, "Register");
  let kind: "invite" | "reset" | null = null;

  // What the token is for: an invitation (address, name, password) or a
  // reset (a new password for an account).
  const lookUp = async () => {
    const t = token.value.trim();
    kind = null;
    about.hidden = true;
    if (!t) return;
    try {
      const i = await api.invite(t);
      kind = i.kind;
      error.hide();
      const reset = i.kind === "reset";
      emailRow.hidden = reset;
      nameRow.hidden = reset;
      email.required = !reset;
      name.required = !reset;
      submit.textContent = reset ? "Set the new password" : "Register";
      about.textContent = reset
        ? `A new password for ${i.email ?? "your account"}.`
        : i.note
          ? `An invitation (${i.note}).`
          : "An invitation.";
      about.hidden = false;
    } catch (e) {
      error.show(message(e));
    }
  };
  token.addEventListener("change", () => void lookUp());

  const form = h(
    "form.auth-form",
    {
      onsubmit: async (e: Event) => {
        e.preventDefault();
        error.hide();
        if (password.value !== again.value) return error.show("The two passwords differ.");
        if (password.value.length < MIN_PASSWORD) return error.show(`A password has at least ${MIN_PASSWORD} characters.`);
        if (!kind) await lookUp();
        if (!kind) return;
        submit.disabled = true;
        try {
          const user = await api.register({
            token: token.value,
            email: kind === "invite" ? email.value : undefined,
            name: kind === "invite" ? name.value : undefined,
            password: password.value,
          });
          shell.signedIn(user);
        } catch (err) {
          error.show(message(err));
        } finally {
          submit.disabled = false;
        }
      },
    },
    h("label", {}, "Invitation token", token),
    about,
    emailRow,
    nameRow,
    h("label", {}, `Password (at least ${MIN_PASSWORD} characters)`, password),
    h("label", {}, "Password again", again),
    submit,
  );
  shell.app.replaceChildren(
    shell.header(null),
    h(
      "main.auth",
      {},
      h("h1", {}, "Register"),
      h("p.muted", {}, "With the token you were given: it invites you, or lets you set a new password."),
      error.el,
      form,
      h("p.muted.small", {}, "Already have an account? ", h("a", { href: "/#/signin" }, "Sign in"), "."),
    ),
  );
  if (initialToken) {
    void lookUp();
    email.focus();
  } else token.focus();
}

export function renderAccount(shell: Shell) {
  const me = shell.me();
  if (!me) return;
  const error = errorLine();
  const done = h("p.ok", { hidden: true, role: "status" });
  const say = (text: string) => {
    done.textContent = text;
    done.hidden = false;
    error.hide();
  };
  const parts: Node[] = [
    h(
      "dl.facts",
      {},
      h("dt", {}, "Name"),
      h("dd", {}, me.name),
      h("dt", {}, "Role"),
      h("dd", {}, me.role === "admin" ? "Administrator" : "Guest"),
      h("dt", {}, "Signs in with"),
      h("dd", {}, me.oidc ? "the sign-in provider" : (me.email ?? "an e-mail address")),
    ),
  ];
  parts.push(appearance(shell, error), browserSettings(shell), connectionTest());
  if (me.oidc) {
    parts.push(h("p.muted", {}, "Your name and password are your sign-in provider's: change them there."));
  } else {
    const name = h("input", { value: me.name, maxLength: 64, required: true, "aria-label": "Name" });
    const current = h("input", { type: "password", autocomplete: "current-password", "aria-label": "Current password" });
    const next = h("input", {
      type: "password",
      autocomplete: "new-password",
      minLength: MIN_PASSWORD,
      "aria-label": "New password",
    });
    const again = h("input", { type: "password", autocomplete: "new-password", "aria-label": "New password again" });
    parts.push(
      h(
        "form.auth-form",
        {
          onsubmit: async (e: Event) => {
            e.preventDefault();
            try {
              const user = await api.updateMe({ name: name.value });
              shell.signedIn(user, "#/account");
              say("Name changed.");
            } catch (err) {
              error.show(message(err));
            }
          },
        },
        h("h2", {}, "Name"),
        h("label", {}, "Name (others see it)", name),
        h("button.primary", { type: "submit" }, "Change the name"),
      ),
      h(
        "form.auth-form",
        {
          onsubmit: async (e: Event) => {
            e.preventDefault();
            if (next.value !== again.value) return error.show("The two new passwords differ.");
            try {
              await api.updateMe({ password: next.value, currentPassword: current.value });
              current.value = next.value = again.value = "";
              say("Password changed: your other sessions are signed out.");
            } catch (err) {
              error.show(message(err));
            }
          },
        },
        h("h2", {}, "Password"),
        h("label", {}, "Current password", current),
        h("label", {}, `New password (at least ${MIN_PASSWORD} characters)`, next),
        h("label", {}, "New password again", again),
        h("button.primary", { type: "submit" }, "Change the password"),
      ),
    );
  }
  shell.app.replaceChildren(
    shell.header("account"),
    h("main.auth", {}, h("div.account-title", {}, avatar(me, "large"), h("h1", {}, "Your account")), error.el, done, ...parts),
  );
}

/** The app's theme: the account's (shown at once, saved to it). */
function appearance(shell: Shell, error: { show: (text: string) => void }): Node {
  const me = shell.me()!;
  const rows = THEMES.map((t) => {
    const radio = h("input", { type: "radio", name: "theme", value: t.id, checked: themeOf(me) === t.id }) as HTMLInputElement;
    radio.onchange = async () => {
      if (!radio.checked) return;
      const before = themeOf(shell.me() ?? me);
      applyTheme(t.id);
      try {
        shell.updated(await api.updateMe({ theme: t.id }));
      } catch (err) {
        applyTheme(before);
        for (const r of rows) r.checked = r.value === before;
        error.show(message(err));
      }
    };
    return radio;
  });
  return h(
    "section",
    {},
    h("h2", {}, "Appearance"),
    h(
      "div.admin-features",
      { role: "radiogroup", "aria-label": "Theme" },
      ...THEMES.map((t, i) =>
        h("label.admin-feature", {}, h("span.admin-feature-text", {}, h("strong", {}, t.name), h("span.muted.small", {}, t.about)), rows[i]!),
      ),
    ),
  );
}

/** Settings of this browser (kept in it: they depend on the device). */
function browserSettings(shell: Shell): Node {
  const has = "gpu" in navigator;
  const box = h("input.switch", {
    type: "checkbox",
    checked: has && webgpuAllowed(),
    disabled: !has,
    "aria-label": "Draw with WebGPU",
  }) as HTMLInputElement;
  box.onchange = () => setWebgpuAllowed(box.checked);
  const about = has
    ? "Games start drawing on the graphics card: faster at higher resolutions. Off: drawn by the processor, for when the picture is wrong or the tab crashes. While playing, the WebGPU button changes it for that session only."
    : "This browser has no WebGPU: games are drawn by the processor.";
  // The discs downloaded in the player, for their games.
  const kept = h("span.muted.small", {}, "…");
  const remove = h("button.ghost", { hidden: true }, "Remove all") as HTMLButtonElement;
  const list = h("div.admin-features.kept-discs", { hidden: true });
  const showKept = async () => {
    const [discs, space] = await Promise.all([keptDiscs(), navigator.storage?.estimate?.().catch(() => null)]);
    const bytes = discs.reduce((sum, d) => sum + d.bytes, 0);
    const free = space?.quota !== undefined ? ` It allows ${sizeText(Math.max(0, space.quota - (space.usage ?? 0)))} more.` : "";
    remove.hidden = list.hidden = discs.length === 0;
    list.replaceChildren(...discs.map((d) => keptDisc(shell, d, showKept)));
    kept.textContent = discs.length
      ? `${discs.length === 1 ? "One disc" : `${discs.length} discs`} kept in this browser: ${sizeText(bytes)}.${free}`
      : "None. While playing, the Download disc button keeps a game's whole disc in this browser, so that it never waits for the server.";
  };
  remove.onclick = () => {
    if (!confirm("Remove the downloaded discs from this browser? The games stay on the server.")) return;
    void removeDiscs()
      .then(showKept)
      .catch(() => (kept.textContent = "They could not be removed: a game may be running in another tab."));
  };
  void showKept();
  return h(
    "section",
    {},
    h("h2", {}, "This browser"),
    h(
      "div.admin-features",
      {},
      h("label.admin-feature", {}, h("span.admin-feature-text", {}, h("strong", {}, "Draw with WebGPU"), h("span.muted.small", {}, about)), box),
      h("div.admin-feature", {}, h("span.admin-feature-text", {}, h("strong", {}, "Downloaded discs"), kept), remove),
      list,
    ),
  );
}

/** A downloaded disc: its game, how much of it is here, since when, and a
 * button to remove it; `changed` once it is. */
function keptDisc(shell: Shell, disc: KeptDisc, changed: () => Promise<void>): Node {
  const game = shell.games().find((g) => g.id === disc.gameId);
  const name = game ? `${shownTitle(game.title)}${game.discs.length && game.disc ? ` (disc ${game.disc})` : ""}` : "A game no longer in the library";
  const whole = !!game && disc.bytes >= game.size;
  const about = [
    game && platformName(game.console),
    !game ? sizeText(disc.bytes) : whole ? `whole disc, ${sizeText(game.size)}` : `${sizeText(disc.bytes)} of ${sizeText(game.size)}: the rest comes when you play it`,
    disc.at > 0 && `downloaded ${new Date(disc.at).toLocaleDateString(undefined, { dateStyle: "medium" })}`,
  ].filter(Boolean);
  const line = h("span.muted.small", { role: "status" }, about.join(" · "));
  const remove = h("button.ghost", { "aria-label": `Remove ${name}` }, "Remove") as HTMLButtonElement;
  remove.onclick = () => {
    if (!confirm(`Remove ${game ? `the downloaded disc of ${name}` : "this disc"} from this browser?${game ? " The game stays on the server." : ""}`)) return;
    remove.disabled = true;
    void removeDiscs(disc.gameId)
      .then(changed)
      .catch(() => {
        line.textContent = "It could not be removed: the game may be running in another tab.";
        remove.disabled = false;
      });
  };
  return h(
    "div.admin-feature",
    {},
    h("span.admin-feature-text", {}, game ? h("a", { href: `#/game/${encodeURIComponent(game.id)}` }, name) : h("strong", {}, name), line),
    remove,
  );
}

/** Tries the ways rooms connect players directly, from this network. */
function connectionTest(): Node {
  const results = h("ul.connection-test", { "aria-live": "polite" });
  const outcome = h("p.small", { hidden: true, role: "status" });
  const say = (text: string) => {
    outcome.textContent = text;
    outcome.hidden = false;
  };
  const line = (name: string, r: RouteResult | null) =>
    h(
      `li${r ? (r.ok ? ".works" : ".fails") : ""}`,
      {},
      h("strong", {}, name),
      h("span.muted.small", {}, r ? `${r.ok ? "Works" : "Fails"}: ${r.text}` : "Trying…"),
      h("span.muted.small.mono", {}, r?.url ?? ""),
    );
  const run = async () => {
    outcome.hidden = true;
    results.replaceChildren();
    if (typeof RTCPeerConnection === "undefined") return say("This browser has no WebRTC (or it is turned off): inputs go through the server.");
    const ice = await api.iceServers();
    if (!ice.length) return say("This server offers no direct connections: inputs go through it.");
    const lines = routeNames(ice).map((name) => line(name, null));
    results.replaceChildren(...lines);
    const all = await testConnections(ice, (i, r) => lines[i]!.replaceWith(line(r.name, r)));
    const said = verdict(all);
    say(said);
    // When the server records how games run, its administrator sees this too.
    if (await recordTest(
      all.every((r) => r.ok),
      { routes: all, verdict: said },
    )) say(`${said} The server's administrator can see this result.`);
  };
  const button = h("button.ghost", { type: "button" }, "Test") as HTMLButtonElement;
  button.onclick = () => {
    button.disabled = true;
    void run()
      .catch((e: unknown) => say(`The test could not run: ${message(e)}`))
      .finally(() => (button.disabled = false));
  };
  return h(
    "section",
    {},
    h("h2", {}, "Playing together"),
    h(
      "div.admin-features",
      {},
      h(
        "div.admin-feature",
        {},
        h(
          "span.admin-feature-text",
          {},
          h("strong", {}, "Direct connections"),
          h(
            "span.muted.small",
            {},
            "In a room, inputs also go straight to the other players, which is quicker when they are nearer than the server. " +
              "Tries each way from this browser and network: up to 15 seconds, no other player needed.",
          ),
        ),
        button,
      ),
    ),
    results,
    outcome,
  );
}
