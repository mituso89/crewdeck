// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { KeyBinding, SetKeyBindings } from "@contract";

import { effectiveBindings, typingSentence } from "./bindings";
import type { StaticCommandId } from "./commands";
import { KeyboardRow, KeyboardSection, ResetAllKeysButton } from "./SettingsKeyboard";
import { defaultShortcuts, ShortcutsContext, type ShortcutsValue } from "./Shortcuts";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;

function shortcuts(overrides: KeyBinding[], apply: (change: SetKeyBindings) => Promise<void>): ShortcutsValue {
  const bindings = effectiveBindings(overrides);
  return {
    ...defaultShortcuts,
    platform: "other",
    overrides,
    bindings,
    hint: (id) => {
      const keys = bindings.get(id as StaticCommandId);
      return keys ? keys.replace("Mod", "Ctrl") : null;
    },
    apply,
  };
}

async function render(id: StaticCommandId, overrides: KeyBinding[] = []) {
  const apply = vi.fn((change: SetKeyBindings) => {
    void change;
    return Promise.resolve();
  });
  const container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root?.render(
      <ShortcutsContext.Provider value={shortcuts(overrides, apply)}>
        <KeyboardRow id={id} />
        <ResetAllKeysButton />
      </ShortcutsContext.Provider>,
    );
  });
  return { container, apply };
}

function recorder(container: HTMLElement): HTMLButtonElement {
  const button = container.querySelector<HTMLButtonElement>(".key-record");
  if (!button) {
    throw new Error("no recorder");
  }
  return button;
}

async function click(element: Element | null | undefined) {
  await act(async () => {
    element?.dispatchEvent(new MouseEvent("click", { bubbles: true, detail: 1 }));
  });
}

async function record(container: HTMLElement, key: string, init: KeyboardEventInit = {}) {
  const button = recorder(container);
  await click(button);
  act(() => button.focus());
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  const outside = vi.fn();
  window.addEventListener("keydown", outside);
  await act(async () => {
    button.dispatchEvent(event);
    await Promise.resolve();
  });
  window.removeEventListener("keydown", outside);
  return { prevented: event.defaultPrevented, reachedWindow: outside.mock.calls.length > 0 };
}

function buttonNamed(container: HTMLElement, name: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === name);
}

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
});

describe("keyboard settings row", () => {
  it("records a free key without letting it reach the app", async () => {
    const { container, apply } = await render("tasks.toggle");
    expect(recorder(container).textContent).toBe("No key");
    await click(recorder(container));
    expect(recorder(container).textContent).toBe("Press keys…");
    const result = await record(container, "t", { ctrlKey: true, shiftKey: true });
    expect(result).toEqual({ prevented: true, reachedWindow: false });
    expect(apply).toHaveBeenCalledWith({ bindings: [{ command: "tasks.toggle", keys: "Mod+Shift+T" }], reset: [] });
  });

  it("cancels on Esc and refuses a plain key with the reason", async () => {
    const { container, apply } = await render("board.toggle");
    const escape = await record(container, "Escape");
    expect(escape.reachedWindow).toBe(false);
    expect(recorder(container).textContent).toBe("Ctrl+B");
    await record(container, "j");
    expect(container.querySelector(".settings-error")?.textContent).toBe("Add Ctrl or Alt: J alone is for typing.");
    await record(container, "c", { ctrlKey: true });
    expect(container.querySelector(".settings-error")?.textContent).toBe("Ctrl+C is kept for editing text.");
    expect(apply).not.toHaveBeenCalled();
  });

  it("names the command that holds the key and moves it only when asked", async () => {
    const { container, apply } = await render("tasks.toggle");
    await record(container, "d", { ctrlKey: true });
    expect(container.querySelector(".key-conflict")?.textContent).toContain(
      "Ctrl+D is already on “Put the card aside”.",
    );
    await click(buttonNamed(container, "Cancel"));
    expect(container.querySelector(".key-conflict")).toBeNull();
    expect(apply).not.toHaveBeenCalled();
    await record(container, "d", { ctrlKey: true });
    await click(buttonNamed(container, "Move it here"));
    expect(apply).toHaveBeenCalledWith({
      bindings: [
        { command: "card.putAside", keys: null },
        { command: "tasks.toggle", keys: "Mod+D" },
      ],
      reset: [],
    });
  });

  it("clears a key, resets a changed one and resets all", async () => {
    const { container, apply } = await render("board.toggle", [{ command: "board.toggle", keys: "Mod+J" }]);
    expect(container.querySelector(".settings-row-sentence")?.textContent).toBe("Changed; the default is Ctrl+B.");
    await click(buttonNamed(container, "Clear"));
    expect(apply).toHaveBeenLastCalledWith({ bindings: [{ command: "board.toggle", keys: null }], reset: [] });
    await click(buttonNamed(container, "Reset"));
    expect(apply).toHaveBeenLastCalledWith({ bindings: [], reset: ["board.toggle"] });
    await click(buttonNamed(container, "Reset all"));
    expect(apply).toHaveBeenLastCalledWith({ bindings: [], reset: ["board.toggle"] });
  });

  it("asks before a reset takes the default back from another command", async () => {
    const { container, apply } = await render("board.toggle", [
      { command: "board.toggle", keys: null },
      { command: "tasks.toggle", keys: "Mod+B" },
    ]);
    await click(buttonNamed(container, "Reset"));
    expect(container.querySelector(".key-conflict")?.textContent).toContain(
      "The default Ctrl+B is now on “Unfold or fold the Tasks dock”.",
    );
    await click(buttonNamed(container, "Take it back"));
    expect(apply).toHaveBeenCalledWith({
      bindings: [{ command: "tasks.toggle", keys: null }],
      reset: ["board.toggle"],
    });
  });
});

describe("keyboard settings section", () => {
  async function rule(overrides: KeyBinding[], platform: ShortcutsValue["platform"] = "other") {
    const container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    const value = { ...shortcuts(overrides, () => Promise.resolve()), platform };
    await act(async () => {
      root?.render(
        <ShortcutsContext.Provider value={value}>
          <KeyboardSection />
        </ShortcutsContext.Provider>,
      );
    });
    return container.querySelector(".keyboard-rule")?.textContent;
  }

  it("says which shortcuts work while typing", async () => {
    expect(await rule([])).toBe(
      "While you type in a text field, only Ctrl+K, Ctrl+L, Ctrl+E and Ctrl+1 to Ctrl+9 work as shortcuts.",
    );
  });

  it("uses the macOS key names", async () => {
    expect(await rule([], "mac")).toBe(
      "While you type in a text field, only Cmd+K, Cmd+L, Cmd+E and Cmd+1 to Cmd+9 work as shortcuts.",
    );
  });

  it("follows changed and cleared keys", async () => {
    expect(
      await rule([
        { command: "input.focus", keys: "Alt+M" },
        { command: "card.reply", keys: null },
        { command: "card.choose.3", keys: "Mod+J" },
        { command: "board.toggle", keys: "Mod+L" },
      ]),
    ).toBe(
      "While you type in a text field, only Ctrl+K, Alt+M, Ctrl+1, Ctrl+2, Ctrl+J and Ctrl+4 to Ctrl+9 work as shortcuts.",
    );
  });
});

describe("typing sentence", () => {
  it("reads well with one key or none", () => {
    expect(typingSentence(new Map([["search.open", "Mod+K"], ["board.toggle", "Mod+B"]]), "other")).toBe(
      "While you type in a text field, only Ctrl+K works as a shortcut.",
    );
    expect(typingSentence(new Map([["board.toggle", "Mod+B"]]), "other")).toBe(
      "While you type in a text field, no shortcuts work.",
    );
  });
});
