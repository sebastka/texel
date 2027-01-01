// Administration, in four tabs: users (invitations, tokens handed over
// to friends, who type them when registering; users' reset tokens,
// deletion, memory cards), settings (the server's, for everyone),
// activity (the log, the games played), and diagnostics (how well games and
// rooms ran, see admin-diagnostics.ts).

import { avatar } from "./account-menu";
import { ApiError, api, type AccessToken, type ActivityEntry, type InviteRow, type PlayedGame, type Settings, type UnopenedFolder, type UserRow } from "./api";
import { diagnosticsSection } from "./admin-diagnostics";
import { h } from "./dom";
import { shownTitle } from "./meta";
import type { Shell } from "./main";
import { platformName } from "./platforms";

const when = (secs: number | null) => (secs ? new Date(secs * 1000).toLocaleString() : "—");

const quoted = (s: string | null) => `“${s ?? "?"}”`;

/** An activity entry, in words. */
function describe(e: ActivityEntry): string {
  const card = quoted(e.subject);
  const text = (() => {
    switch (e.kind) {
      case "signed-in":
        return e.detail === "registered"
          ? "Registered"
          : e.detail === "oidc"
            ? "Signed in with the sign-in provider"
            : "Signed in with a password";
      case "played":
        return `Played ${e.subject ?? e.gameId ?? "a game"}`;
      case "opened-room":
        return `Opened room ${e.detail ?? ""}`;
      case "joined-room":
        return `Joined room ${e.detail ?? ""}`;
      case "card-created":
        return `Created the card ${card}`;
      case "card-renamed":
        return `Renamed the card ${card} to ${quoted(e.detail)}`;
      case "card-deleted":
        return `Deleted the card ${card}`;
      case "card-replaced":
        return `Replaced the card ${card} with a file`;
      case "save-deleted":
        return `Deleted the save ${e.detail ?? "?"} from ${card}`;
      case "save-copied":
      case "save-moved": {
        const [save, to] = (e.detail ?? "").split(" → ");
        return `${e.kind === "save-moved" ? "Moved" : "Copied"} the save ${save || "?"} from ${card} to ${quoted(to ?? null)}`;
      }
      case "cartridge-replaced":
        return `Put a file in place of the cartridge save of ${e.subject ?? "a game"}`;
      case "cartridge-deleted":
        return `Deleted the cartridge save of ${e.subject ?? "a game"}`;
      default:
        return e.kind;
    }
  })();
  return e.owner ? `${text} (${e.owner}'s)` : text;
}

/** A user's saves, as links to them. */
function savesCell(u: UserRow): Node {
  const link = (console: string, text: string) =>
    h("a", { href: `#/saves/${console}/${u.id}`, title: `${u.name}'s saves: see and manage them` }, text);
  const parts = [
    u.cardsPs1 ? link("ps1", `${u.cardsPs1} PS1`) : null,
    u.cardsPs2 ? link("ps2", `${u.cardsPs2} PS2`) : null,
    u.cartridgeSaves ? link("gb", `${u.cartridgeSaves} cartridge${u.cartridgeSaves === 1 ? "" : "s"}`) : null,
  ].filter((x) => x !== null);
  if (!parts.length) return h("span.muted", {}, "—");
  return h("span", {}, ...parts.flatMap((p, i) => (i ? [" · ", p] : [p])));
}

/** A token just created: shown once, with its link and copy buttons. */
function tokenBox(token: string, what: string): HTMLElement {
  const link = `${location.origin}/register?token=${encodeURIComponent(token)}`;
  const copy = (text: string, button: HTMLButtonElement) => () =>
    void navigator.clipboard?.writeText(text).then(() => {
      button.textContent = "Copied";
    });
  const copyToken = h("button.ghost.small-button", {}, "Copy the token") as HTMLButtonElement;
  const copyLink = h("button.ghost.small-button", {}, "Copy the link") as HTMLButtonElement;
  copyToken.onclick = copy(token, copyToken);
  copyLink.onclick = copy(link, copyLink);
  return h(
    "div.token-box",
    { role: "status" },
    h("p", {}, `${what}: hand it over (it is shown only now).`),
    h("p.token.mono", {}, token),
    h("p.small.mono.token-link", {}, link),
    h("div.card-actions", {}, copyToken, copyLink),
  );
}

/** An access token just created: shown once, with the command that gives it
 * to an assistant. */
function accessTokenBox(token: string): HTMLElement {
  const command = `claude mcp add --transport http texel ${location.origin}/mcp --header "Authorization: Bearer ${token}"`;
  const copy = (label: string, text: string) => {
    const b = h("button.ghost.small-button", { type: "button" }, label) as HTMLButtonElement;
    b.onclick = () =>
      void navigator.clipboard?.writeText(text).then(() => {
        b.textContent = "Copied";
      });
    return b;
  };
  return h(
    "div.token-box",
    { role: "status" },
    h("p", {}, "The token, shown only now: keep it as you would a password."),
    h("p.mono.token-link", {}, token),
    h("p.small", {}, "For Claude Code, in a terminal:"),
    h("p.small.mono.token-link", {}, command),
    h("p.small.muted", {}, `Other assistants: an MCP server over HTTP at ${location.origin}/mcp, with the token as its bearer token.`),
    h("div.card-actions", {}, copy("Copy the command", command), copy("Copy the token", token)),
  );
}

/** The administration's tabs: `#/admin/<tab>`. */
const TABS = [
  { id: "users", name: "Users" },
  { id: "settings", name: "Settings" },
  { id: "activity", name: "Activity" },
  { id: "diagnostics", name: "Diagnostics" },
] as const;
export type AdminTab = (typeof TABS)[number]["id"];

export const parseAdminTab = (s: string | undefined): AdminTab => TABS.find((t) => t.id === s)?.id ?? "users";

export async function renderAdmin(shell: Shell, tab: AdminTab) {
  const me = shell.me();
  if (me?.role !== "admin") {
    shell.app.replaceChildren(shell.header("admin"), h("main.page", {}, h("p.error", {}, "For administrators.")));
    return;
  }
  const error = h("p.error", { hidden: true, role: "alert" });
  const fail = (e: unknown) => {
    error.textContent = e instanceof ApiError ? e.message : String(e);
    error.hidden = false;
  };
  const fresh = h("div");
  const invitesBody = h("tbody");
  const usersBody = h("tbody");
  const note = h("input", { placeholder: "Who it is for (a note)", maxLength: 100, "aria-label": "Note" });
  const features = h("div.admin-features");
  const assistants = h("section", { hidden: true, "aria-label": "Access tokens" });
  const freshToken = h("div");
  const tokensBody = h("tbody");
  const tokenName = h("input", { placeholder: "What it is for: “Claude on my laptop”", maxLength: 100, required: true, "aria-label": "Name" });
  const tokenDays = h(
    "select",
    { "aria-label": "How long it works" },
    ...[30, 90, 365].map((d) => h("option", { value: String(d), selected: d === 90 }, d === 365 ? "For a year" : `For ${d} days`)),
  ) as HTMLSelectElement;

  /** A switch per setting, saved as soon as it changes. */
  const renderFeatures = (settings: Settings) => {
    assistants.hidden = !settings.assistants;
    const toggle = (key: keyof Settings, title: string, about: string) => {
      const box = h("input.switch", { type: "checkbox", checked: settings[key], "aria-label": title }) as HTMLInputElement;
      box.onchange = () => {
        box.disabled = true;
        void api
          .saveSettings({ ...settings, [key]: box.checked })
          .then(renderFeatures, (e: unknown) => {
            box.checked = settings[key];
            fail(e);
          })
          .finally(() => (box.disabled = false));
      };
      return h(
        "label.admin-feature",
        {},
        h(
          "span.admin-feature-text",
          {},
          h("strong", {}, title),
          h("span.muted.small", {}, about),
        ),
        box,
      );
    };
    features.replaceChildren(
      toggle(
        "visitors",
        "Visitors: play without an account",
        "Anyone reaching the server plays discs from their own computer (CUE/BIN, ISO, CHD, PBP or zip, never sent to the server), " +
          "with the open-source BIOSes or a BIOS file of their own; their memory cards and save states stay in their " +
          "browser. They also open rooms for such discs (each member supplies the same copy): the server relays " +
          "their games, its bandwidth. Nothing of the library becomes theirs but the open-source BIOSes.",
      ),
      toggle(
        "visitorsDirect",
        "Visitors: direct connections",
        "Rooms opened by visitors offer direct connections (WebRTC: inputs straight between players), and visitors " +
          "get logins for the TURN relay, whose bandwidth is yours. Off: visitors in users' rooms still connect " +
          "directly where a path exists (STUN), never through the relay. Needs TEXEL_STUN_URLS or TEXEL_TURN_URLS; " +
          "rooms opened from now on, members joining from now on.",
      ),
      toggle(
        "diagnostics",
        "Diagnostics: record how games run",
        "To find out what went wrong on players' computers and networks: speed, stalls, how direct connections were " +
          "tried and why they failed, browsers, errors, and what players report. In the Diagnostics tab for 14 days, " +
          "and in the server's log. Players are told while they play. Never the chat nor any login; addresses are " +
          "shortened. Games started and rooms opened from now on.",
      ),
      toggle(
        "assistants",
        "Assistants: read the library and the diagnostics",
        "An AI assistant you give an access token to (below) looks up the library's games and BIOSes, what was " +
          "played, the recorded diagnostics and these settings, over MCP. It changes nothing, gets no game, BIOS or " +
          "save, and is not told who anyone is: players are numbered, addresses left out. Off: no token opens anything.",
      ),
    );
  };

  const folders = h("div");
  /** The library's folders that could not be opened: their games are missing
   * from the lists, without a word there. */
  const renderFolders = (list: UnopenedFolder[]) => {
    if (!list.length) return folders.replaceChildren();
    const again = h("button.ghost.small-button", {}, "Look again") as HTMLButtonElement;
    again.onclick = () => {
      again.disabled = true;
      again.textContent = "Looking…";
      void api
        .rescan()
        .then(() => api.unopenedFolders())
        .then(renderFolders)
        .catch((e: unknown) => {
          fail(e);
          renderFolders(list);
        });
    };
    folders.replaceChildren(
      h(
        "section.admin-folders",
        { "aria-label": "Folders that could not be opened" },
        h("strong", {}, list.length === 1 ? "A folder of the library could not be opened" : `${list.length} folders of the library could not be opened`),
        h("p.muted.small", {}, "What they hold is missing from the lists. Check the paths in the server's configuration, and that the storage is mounted."),
        h(
          "ul",
          {},
          ...list.map((f) => h("li", {}, `${platformName(f.console)} ${f.games ? "games" : "BIOSes"}: `, h("code", {}, f.dir), f.missing ? " (not found)" : " (not readable)")),
        ),
        again,
      ),
    );
  };

  const confirmButton = (label: string, run: () => void) => {
    const b = h(
      "button.ghost.small-button.danger",
      {
        onclick: () => {
          if (b.dataset.armed) run();
          else {
            b.dataset.armed = "1";
            b.textContent = `${label}: sure?`;
          }
        },
      },
      label,
    );
    return b;
  };

  const inviteRow = (i: InviteRow) => {
    const now = Date.now() / 1000;
    const state = i.usedAt
      ? `Used ${when(i.usedAt)}${i.usedBy ? ` by ${i.usedBy}` : ""}`
      : i.expiresAt < now
        ? "Expired"
        : `Valid until ${when(i.expiresAt)}`;
    return h(
      "tr",
      {},
      h("td", { "data-label": "Kind" }, i.kind === "reset" ? `Reset (${i.user ?? "?"})` : "Invitation"),
      h("td", { "data-label": "Note" }, i.note || "—"),
      h("td", { "data-label": "Created" }, `${when(i.createdAt)}${i.createdBy ? ` by ${i.createdBy}` : ""}`),
      h("td", { "data-label": "State" }, state),
      h(
        "td",
        {},
        confirmButton("Delete", () => void api.deleteInvite(i.id).then(refresh, fail)),
      ),
    );
  };

  const tokenRow = (t: AccessToken) =>
    h(
      "tr",
      {},
      h("td", { "data-label": "Name" }, t.name),
      h("td", { "data-label": "Created" }, `${when(t.createdAt)} by ${t.createdBy}`),
      h("td", { "data-label": "Works until" }, t.expiresAt < Date.now() / 1000 ? "Expired" : when(t.expiresAt)),
      h("td", { "data-label": "Last used" }, t.usedAt ? when(t.usedAt) : "Never"),
      h("td", {}, confirmButton("Revoke", () => void api.deleteAccessToken(t.id).then(refresh, fail))),
    );

  const userRow = (u: UserRow) =>
    h(
      "tr",
      {},
      h(
        "td",
        { "data-label": "Name" },
        h("span.user-cell", {}, avatar(u), u.name, u.role === "admin" ? h("span.badge.accent", {}, "Admin") : null),
      ),
      h("td", { "data-label": "Signs in with" }, u.kind === "oidc" ? "Sign-in provider" : (u.email ?? "—")),
      h("td", { "data-label": "Since" }, when(u.createdAt)),
      h("td", { "data-label": "Last seen" }, when(u.lastSeenAt)),
      h("td", { "data-label": "Saves" }, savesCell(u)),
      h(
        "td",
        {},
        u.kind === "password"
          ? h(
              "button.ghost.small-button",
              {
                title: "A token with which they set a new password (on the registration page)",
                onclick: () =>
                  void api.resetUser(u.id).then((t) => {
                    fresh.replaceChildren(tokenBox(t.token, `A reset token for ${u.name}`));
                    void refresh();
                  }, fail),
              },
              "Reset password",
            )
          : null,
        u.id !== me.id ? confirmButton("Delete", () => void api.deleteUser(u.id).then(refresh, fail)) : null,
      ),
    );

  /** Reloads the shown tab's lists. */
  async function refresh() {
    try {
      if (tab === "users") {
        const [invites, users] = await Promise.all([api.invites(), api.users()]);
        invitesBody.replaceChildren(...invites.map(inviteRow));
        usersBody.replaceChildren(...users.map(userRow));
      } else if (tab === "settings") {
        const [settings, unopened, tokens] = await Promise.all([api.settings(), api.unopenedFolders(), api.accessTokens()]);
        tokensBody.replaceChildren(...(tokens.length ? tokens.map(tokenRow) : [h("tr", {}, h("td.muted", { colSpan: 5 }, "No token yet."))]));
        renderFeatures(settings);
        renderFolders(unopened);
      }
      else if (tab === "activity") activity.users(await api.users());
      else diagnostics.recording((await api.settings()).diagnostics);
    } catch (e) {
      fail(e);
    }
  }

  const table = (heads: string[], body: HTMLElement) =>
    h("div.table-wrap", {}, h("table.admin-table", {}, h("thead", {}, h("tr", {}, ...heads.map((t) => h("th", {}, t)))), body));

  assistants.append(
    h("h2", {}, "Access tokens"),
    h("p.muted", {}, "For assistants only: a token opens neither the website nor the library's files. It stops working once revoked, at its date, or with its maker's account."),
    h(
      "form.invite-form",
      {
        onsubmit: (e: Event) => {
          e.preventDefault();
          void api.createAccessToken(tokenName.value, Number(tokenDays.value)).then((t) => {
            freshToken.replaceChildren(accessTokenBox(t.token));
            tokenName.value = "";
            void refresh();
          }, fail);
        },
      },
      tokenName,
      tokenDays,
      h("button.primary", { type: "submit" }, "Create a token"),
    ),
    freshToken,
    table(["Name", "Created", "Works until", "Last used", ""], tokensBody),
  );

  const activity = activitySection(table, fail);
  const diagnostics = diagnosticsSection(table, fail);

  const sections: Record<AdminTab, (HTMLElement | null)[]> = {
    users: [
      h("h2", {}, "Invitations"),
      h(
        "p.muted",
        {},
        "Invite a friend without an account at your sign-in provider: they register with the token, choosing their " +
          "e-mail address, name and password. A token is used once.",
      ),
      h(
        "form.invite-form",
        {
          onsubmit: (e: Event) => {
            e.preventDefault();
            void api.createInvite(note.value).then((t) => {
              fresh.replaceChildren(tokenBox(t.token, "An invitation"));
              note.value = "";
              void refresh();
            }, fail);
          },
        },
        note,
        h("button.primary", { type: "submit" }, "Create an invitation"),
      ),
      fresh,
      table(["Kind", "Note", "Created", "State", ""], invitesBody),
      h("h2", {}, "Users"),
      h(
        "p.muted",
        {},
        "Administrators are the sign-in provider's users the configuration names; everyone else is a guest. " +
          "Deleting a user deletes their saves and save states.",
      ),
      table(["Name", "Signs in with", "Since", "Last seen", "Saves", ""], usersBody),
    ],
    settings: [
      folders,
      h(
        "p.muted",
        {},
        "For everyone, saved as soon as they change. Netplay's rollback and datagrams are each room's: its host " +
          "chooses them in the room bar.",
      ),
      features,
      assistants,
    ],
    activity: [
      h(
        "p.muted",
        {},
        "What users do: sign-ins, games started, rooms, and changes to memory cards (theirs, or an administrator's " +
          "to someone else's). What games write to their cards as they save is not listed. Kept a year.",
      ),
      activity.element,
    ],
    diagnostics: [
      h(
        "p.muted",
        {},
        "How well games and rooms ran: speed, connections, browsers, errors, and what players reported. Kept 14 days. " +
          "The same is in the server's log, for as long as that is kept.",
      ),
      diagnostics.element,
    ],
  };
  const tabs = h(
    "nav.subtabs",
    { "aria-label": "Administration" },
    ...TABS.map(({ id, name }) =>
      h(`a.subtab${id === tab ? ".active" : ""}`, { href: `#/admin/${id}`, ...(id === tab ? { "aria-current": "page" } : {}) }, name),
    ),
  );
  shell.app.replaceChildren(
    shell.header("admin"),
    h("main.page", {}, h("div.page-head", {}, h("h1", {}, "Administration")), tabs, error, ...sections[tab]),
  );
  await refresh();
  if (tab === "activity") await activity.load();
  if (tab === "diagnostics") await diagnostics.load();
}

/** The activity log and the games played, of everyone or of a user. */
function activitySection(table: (heads: string[], body: HTMLElement) => HTMLElement, fail: (e: unknown) => void) {
  const who = h("select", { "aria-label": "Whose activity" }, h("option", { value: "" }, "Everyone")) as HTMLSelectElement;
  const playedBody = h("tbody");
  const logBody = h("tbody");
  const playedWrap = h("div");
  const more = h("button.ghost.small-button", { hidden: true }, "Older…") as HTMLButtonElement;
  const PAGE = 100;
  let oldest: number | undefined;
  const user = () => (who.value ? Number(who.value) : undefined);
  const at = (ms: number) => new Date(ms).toLocaleString();

  const playedRow = (p: PlayedGame, everyone: boolean) =>
    h(
      "tr",
      {},
      everyone ? h("td", { "data-label": "User" }, p.user) : null,
      h("td", { "data-label": "Game" }, p.title ? shownTitle(p.title) : p.gameId),
      h("td.num", { "data-label": "Times" }, String(p.times)),
      h("td", { "data-label": "Last" }, at(p.last)),
    );
  const logRow = (e: ActivityEntry) =>
    h("tr", {}, h("td.nowrap", { "data-label": "When" }, at(e.at)), h("td", { "data-label": "User" }, e.user), h("td", { "data-label": "What" }, describe(e)));

  async function page(reset: boolean) {
    try {
      const entries = await api.activity({ user: user(), before: reset ? undefined : oldest, limit: PAGE });
      if (reset) logBody.replaceChildren();
      logBody.append(...entries.map(logRow));
      if (!logBody.childElementCount) logBody.append(h("tr", {}, h("td.muted", { colSpan: 3 }, "Nothing yet.")));
      oldest = entries.at(-1)?.id;
      more.hidden = entries.length < PAGE;
    } catch (e) {
      fail(e);
    }
  }

  async function load() {
    const everyone = user() === undefined;
    try {
      const played = await api.playedGames(user());
      playedWrap.replaceChildren(
        h("h3", {}, "Games played"),
        played.length
          ? table(everyone ? ["User", "Game", "Times", "Last"] : ["Game", "Times", "Last"], playedBody)
          : h("p.muted", {}, "None yet."),
      );
      playedBody.replaceChildren(...played.map((p) => playedRow(p, everyone)));
    } catch (e) {
      fail(e);
    }
    await page(true);
  }

  who.onchange = () => void load();
  more.onclick = () => void page(false);
  return {
    element: h("div.activity", {}, h("label.activity-who", {}, "Whose ", who), playedWrap, h("h3", {}, "Log"), table(["When", "User", "What"], logBody), more),
    load,
    /** The users to choose from (kept when the list is drawn again). */
    users(list: UserRow[]) {
      const chosen = who.value;
      who.replaceChildren(h("option", { value: "" }, "Everyone"), ...list.map((u) => h("option", { value: String(u.id) }, u.name)));
      who.value = chosen;
    },
  };
}
