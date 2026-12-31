// A button and the menu it opens: keyboard use, and closing on a click or
// focus elsewhere.

import { h } from "./dom";

let menus = 0;

/** `menu`'s entries have the role "menuitem" or "menuitemradio"; `first`:
 * the one to focus when it opens (else its first). `cls`: of the element
 * around both. */
export function dropdown(cls: string, button: HTMLButtonElement, menu: HTMLElement, first?: HTMLElement) {
  menu.id = `menu-${++menus}`;
  menu.hidden = true;
  menu.setAttribute("role", "menu");
  button.type = "button";
  button.setAttribute("aria-haspopup", "menu");
  button.setAttribute("aria-expanded", "false");
  const root = h(`div.${cls}` as "div", {}, button, menu);
  const items = () => Array.from(menu.querySelectorAll<HTMLElement>('[role^="menuitem"]'));

  // Closes on a click or focus outside it.
  const outside = (e: Event) => {
    if (!root.contains(e.target as Node)) close(false);
  };
  function open() {
    menu.hidden = false;
    button.setAttribute("aria-expanded", "true");
    button.setAttribute("aria-controls", menu.id);
    (first ?? items()[0])?.focus();
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
  }
  function close(focusButton: boolean) {
    if (menu.hidden) return;
    menu.hidden = true;
    button.setAttribute("aria-expanded", "false");
    button.removeAttribute("aria-controls");
    document.removeEventListener("pointerdown", outside);
    document.removeEventListener("focusin", outside);
    if (focusButton) button.focus();
  }

  button.addEventListener("click", () => (menu.hidden ? open() : close(false)));
  button.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      open();
    }
  });
  menu.addEventListener("keydown", (e) => {
    const list = items();
    const i = list.indexOf(document.activeElement as HTMLElement);
    const focus = (n: number) => list[(n + list.length) % list.length]?.focus();
    switch (e.key) {
      case "ArrowDown":
        focus(i + 1);
        break;
      case "ArrowUp":
        focus(i - 1);
        break;
      case "Home":
        focus(0);
        break;
      case "End":
        focus(list.length - 1);
        break;
      case "Escape":
        close(true);
        break;
      case "Tab":
        close(false);
        return;
      default:
        return;
    }
    e.preventDefault();
  });
  return { root, close };
}
