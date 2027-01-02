// The Players panel of the player's toolbar (who plays with what), and the
// dialog that sets up a gamepad's layout one control at a time.

import type { Input } from "./input";
import { hasMouse } from "./mouse";
import { Learner, mappingFor, padName, saveMapping, savedMapping } from "./gamepad";

function node<K extends keyof HTMLElementTagNameMap>(tag: K, cls: string, text = ""): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text) e.textContent = text;
  return e;
}

/** What the panel needs of the game being played. */
export interface PlayersOf {
  readonly input: Input;
  /** Game input stops while a gamepad is being set up. */
  inputSuspended: boolean;
  readonly analogModes: readonly boolean[];
  pressAnalog(port: number): void;
  seatsChanged(): void;
}

/** A line of the panel: a device, and what can be done with it. */
function device(name: string, note: string, ...actions: HTMLButtonElement[]): HTMLElement {
  const line = node("li", "player-device");
  const text = node("span", "", name);
  if (note) text.append(" ", node("span", "muted small", note));
  line.append(text, ...actions);
  return line;
}

/**
 * The Players button of the player's toolbar, and its panel: what each of
 * the players here plays with (two, or one for each console linked), to change it, and to set up a gamepad's
 * layout. `analog`: the console's controllers have an Analog button worth
 * showing (PlayStation). `one`: the console has one player, with all there
 * is here.
 */
export function playersPanel(playing: () => PlayersOf | null, analog: boolean, alone: () => boolean = () => false) {
  const panel = node("div", "players-panel");
  panel.hidden = true;
  const button = node("button", "ghost pad-chip");
  /** What is shown, to draw it again only once it changes. */
  let shown = "";

  const action = (key: string, text: string, title: string, run: () => void) => {
    const b = node("button", "ghost small-button", text);
    b.dataset.key = key;
    b.title = title;
    b.addEventListener("click", () => {
      run();
      playing()?.seatsChanged();
      refresh();
    });
    return b;
  };

  const draw = (p: PlayersOf, pads: Gamepad[]) => {
    const { input } = p;
    const { seats } = input;
    const setup = (pad: Gamepad) =>
      action(
        `setup-${pad.index}`,
        mappingFor(pad).known ? "Buttons" : "Set up",
        "Records where this gamepad's buttons and sticks are, one at a time",
        () => openSetup(pad, (on) => (p.inputSuspended = on), refresh),
      );
    const layout = (pad: Gamepad) => {
      const { known, custom } = mappingFor(pad);
      return known ? (custom ? "your own layout" : "") : "unknown to the browser: its buttons may be wrong";
    };
    const one = alone() && !input.together;
    const mouse = hasMouse() ? "Keyboard and mouse" : "Keyboard";

    if (one || input.together) {
      const list = node("ul", "player-devices");
      // (Two gamepads play: see Seats.)
      const mine = input.together ? pads.slice(0, 1) : pads.filter((pad) => seats.of(pad.index) !== null);
      list.append(device(one ? "Keyboard" : mouse, ""), ...mine.map((pad) => device(padName(pad), layout(pad), setup(pad))));
      const box = node("section", "player-box");
      box.append(node("h3", "", "You"), list);
      panel.replaceChildren(
        box,
        node(
          "p",
          "muted",
          one
            ? "One player: the keyboard and the gamepads all play."
            : "In a room, one player a computer: the keyboard, the mouse and the first gamepad all play the controller you hold.",
        ),
      );
      return;
    }

    const give = (key: string, name: string, to: number, run: () => void) =>
      action(`${key}-${to}`, `Give to player ${to + 1}`, `${name} plays as player ${to + 1}`, run);
    const padLine = (pad: Gamepad) => {
      const seat = seats.of(pad.index);
      const others = seats.all().filter((to) => to !== seat);
      const gives = others.map((to) => give(`pad-${pad.index}`, padName(pad), to, () => seats.give(pad.index, to)));
      return device(padName(pad), layout(pad), setup(pad), ...gives);
    };
    const boxes = seats.all().map((seat) => {
      const box = node("section", "player-box");
      const list = node("ul", "player-devices");
      if (seats.keyboard === seat) {
        const others = seats.all().filter((to) => to !== seat);
        list.append(device(mouse, "", ...others.map((to) => give("keyboard", mouse, to, () => (seats.keyboard = to)))));
      }
      list.append(...pads.filter((pad) => seats.of(pad.index) === seat).map(padLine));
      if (!list.childElementCount) list.append(node("li", "muted", "Nothing to play with yet: connect a gamepad and press a button on it."));
      const title = node("h3", "", `Player ${seat + 1}`);
      box.append(title, list);
      if (analog) {
        const on = p.analogModes[seat];
        const b = action(`analog-${seat}`, `Analog: ${on ? "on" : "off"}`, `The Analog button of player ${seat + 1}'s controller`, () => p.pressAnalog(seat));
        b.setAttribute("aria-pressed", String(on));
        b.classList.add("toggle");
        box.append(b);
      }
      return box;
    });
    const spare = pads.filter((pad) => seats.of(pad.index) === null);
    panel.replaceChildren(...boxes);
    if (spare.length) {
      const box = node("section", "player-box");
      const list = node("ul", "player-devices");
      list.append(...spare.map(padLine));
      box.append(node("h3", "", "Not playing"), list);
      panel.append(box);
    }
    const foot = node("div", "players-foot");
    foot.append(
      node(
        "p",
        "muted",
        seats.players === 2
          ? "For two players on this screen. Each game starts with the keyboard and the first gamepad for player 1, the second gamepad for player 2."
          : `For ${seats.players} players on this screen${seats.shared ? "" : ", each with their own console"}: the next gamepads play the next ones.`,
      ),
    );
    if (seats.players === 2) foot.append(action("swap", "Swap the players", "Each player gets the other's devices", () => seats.swap()));
    panel.append(foot);
  };

  const refresh = () => {
    const p = playing();
    const pads = p?.input.gamepads() ?? [];
    const one = alone();
    const unknown = pads.some((pad) => !mappingFor(pad).known);
    button.classList.toggle("warn", unknown);
    button.textContent = unknown ? "Set up gamepad" : one ? "Controllers" : "Players";
    button.title = unknown
      ? "The browser does not know a gamepad's layout, so its buttons may be wrong. Click to set it up."
      : one
        ? "What plays: the keyboard, and the gamepads with their buttons."
        : "The players on this screen: who plays with the keyboard, and with which gamepad.";
    button.setAttribute("aria-expanded", String(!panel.hidden));
    if (panel.hidden || !p) return;
    const now = JSON.stringify([
      one,
      p.input.together,
      p.input.seats.keyboard,
      p.input.seats.players,
      p.analogModes,
      pads.map((pad) => [pad.index, pad.id, p.input.seats.of(pad.index), mappingFor(pad).known, mappingFor(pad).custom]),
    ]);
    if (now === shown) return;
    shown = now;
    const key = panel.contains(document.activeElement) ? (document.activeElement as HTMLElement).dataset.key : undefined;
    draw(p, pads);
    if (key) panel.querySelector<HTMLElement>(`[data-key="${key}"]`)?.focus();
  };
  // Browsers only reveal gamepads once a button is pressed: keep checking.
  const timer = setInterval(() => {
    if (button.isConnected) refresh();
    else clearInterval(timer);
  }, 500);
  button.addEventListener("click", () => {
    panel.hidden = !panel.hidden;
    refresh();
  });
  refresh();
  return { button, panel };
}

function openSetup(pad: Gamepad, suspend: (on: boolean) => void, onClose: () => void) {
  suspend(true);
  const learner = new Learner();
  const backdrop = node("div", "dialog-backdrop");
  const dialog = node("div", "dialog");
  dialog.setAttribute("role", "dialog");
  dialog.setAttribute("aria-modal", "true");
  const title = node("h2", "", `Set up ${padName(pad)}`);
  const intro = node(
    "p",
    "muted small",
    "Press each control when asked, or skip it. Keep the other controls still: the first thing that moves is recorded.",
  );
  const prompt = node("p", "setup-prompt");
  const progress = node("p", "muted small");
  const actions = node("div", "dialog-actions");
  const skip = node("button", "ghost", "Skip");
  const save = node("button", "primary", "Save");
  const reset = node("button", "ghost", "Use the browser's layout");
  const cancel = node("button", "ghost", "Cancel");
  reset.hidden = !savedMapping(pad.id);
  actions.append(reset, cancel, skip, save);
  dialog.append(title, intro, prompt, progress, actions);
  backdrop.append(dialog);
  document.body.append(backdrop);

  let frame = 0;
  const close = () => {
    cancelAnimationFrame(frame);
    window.removeEventListener("keydown", onKey, true);
    backdrop.remove();
    suspend(false);
    onClose();
  };
  const render = () => {
    const step = learner.steps[learner.index];
    const set = Object.keys(learner.mapping.buttons).length + Object.keys(learner.mapping.sticks).length;
    if (step) {
      prompt.textContent = step.kind === "stick" ? step.label : `Press ${step.label}`;
      progress.textContent = `Step ${learner.index + 1} of ${learner.steps.length} · ${set} set so far`;
    } else {
      prompt.textContent = "Done";
      progress.textContent = `${set} of ${learner.steps.length} controls set. Save to use this layout for this model of gamepad, in this browser.`;
    }
    skip.hidden = learner.done;
    save.hidden = !learner.done;
  };
  const tick = () => {
    const current = navigator.getGamepads?.()[pad.index];
    if (!current?.connected) {
      progress.textContent = "The gamepad was disconnected.";
      return;
    }
    if (learner.update(current)) render();
    frame = requestAnimationFrame(tick);
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      close();
    }
  };
  skip.addEventListener("click", () => {
    learner.skip();
    render();
  });
  save.addEventListener("click", () => {
    saveMapping(pad.id, learner.mapping);
    close();
  });
  reset.addEventListener("click", () => {
    saveMapping(pad.id, null);
    close();
  });
  cancel.addEventListener("click", close);
  window.addEventListener("keydown", onKey, true);
  render();
  frame = requestAnimationFrame(tick);
}
