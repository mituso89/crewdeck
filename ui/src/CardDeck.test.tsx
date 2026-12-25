// @vitest-environment jsdom

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";

import type { Card, CardShape, DecisionOption } from "@contract";

import { CardDeck } from "./CardDeck";
import { cardAnswerForKey } from "./cardKeys";

const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "style.css"), "utf8");

function options(ids: string[], labels?: string[]): DecisionOption[] {
  return ids.map((id, index) => ({
    id,
    label: labels?.[index] ?? id,
    recommended: false,
  }));
}

function decision(ids: string[], labels?: string[]): CardShape {
  return { kind: "decision", options: options(ids, labels), answer: null, expiredAtMs: null };
}

function card(purpose: Card["purpose"], shape: CardShape, bodyHtml = "body"): Card {
  return {
    id: `card-${purpose}`,
    taskId: "task",
    title: `${purpose} title`,
    bodyHtml,
    shape,
    purpose,
    createdAtMs: 1,
    resolvedAtMs: null,
  };
}

interface Rendered {
  container: HTMLElement;
  root: Root;
  answers: Array<string | null>;
  toggles: number;
  asides: number;
  remembered: string[];
}

function renderCard(shown: Card, maximized = false): Rendered {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  const rendered: Rendered = { container, root, answers: [], toggles: 0, asides: 0, remembered: [] };
  act(() => {
    root.render(
      <CardDeck
        card={shown}
        taskKeyLabel="CR-1"
        stackDepth={3}
        maximized={maximized}
        leaving={false}
        enterMotion={null}
        note=""
        confirming={false}
        sharingOn={false}
        onConfirm={() => {}}
        onKeep={() => {}}
        onNoteChange={() => {}}
        onAnswer={(_card, optionId) => rendered.answers.push(optionId)}
        onAllowAndRemember={(shownCard) => rendered.remembered.push(shownCard.id)}
        onToggleMaximize={() => {
          rendered.toggles += 1;
        }}
        onPutAside={() => {
          rendered.asides += 1;
        }}
      />,
    );
  });
  return rendered;
}

function clickButton(container: HTMLElement, label: string) {
  const button = [...container.querySelectorAll<HTMLButtonElement>(".acts button")].find((candidate) =>
    candidate.textContent?.includes(label),
  );
  expect(button, label).toBeDefined();
  act(() => {
    button?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  });
}

const originalRender = renderCard;

afterEach(() => {
  document.body.innerHTML = "";
});

describe("CardDeck purposes", () => {
  it("renders a plain decision with its note input and answers with the option id", () => {
    const rendered = originalRender(card("decision", decision(["yes", "no"], ["Yes", "No"])));
    expect(rendered.container.textContent).toContain("DECISION");
    expect(rendered.container.querySelector("input")).not.toBeNull();
    expect(rendered.container.textContent).toContain("Ctrl+1");
    clickButton(rendered.container, "Yes");
    expect(rendered.answers).toEqual(["yes"]);
    act(() => rendered.root.unmount());
  });

  it("renders a permission with its real choices and no note input", () => {
    const rendered = originalRender(
      card("permission", decision(["allow", "reject"], ["Allow once", "Reject"])),
    );
    expect(rendered.container.textContent).toContain("PERMISSION");
    expect(rendered.container.textContent).toContain("Allow once");
    expect(rendered.container.textContent).toContain("Reject");
    expect(rendered.container.querySelector("input")).toBeNull();
    clickButton(rendered.container, "Allow once");
    expect(rendered.answers).toEqual(["allow"]);
    act(() => rendered.root.unmount());
  });

  it("renders a pull request merge as MERGE with its real choices and note input", () => {
    const rendered = originalRender(
      card("merge", decision(["merge", "decline"], ["Merge", "Do not merge"])),
    );
    expect(rendered.container.textContent).toContain("MERGE");
    expect(rendered.container.querySelector("input")).not.toBeNull();
    clickButton(rendered.container, "Do not merge");
    expect(rendered.answers).toEqual(["decline"]);
    act(() => rendered.root.unmount());
  });

  it("renders a local merge as MERGE with land, discard, and note input", () => {
    const rendered = originalRender(
      card("merge", decision(["land", "discard"], ["Land", "Discard"])),
    );
    expect(rendered.container.textContent).toContain("MERGE");
    expect(rendered.container.querySelector("input")).not.toBeNull();
    clickButton(rendered.container, "Land");
    expect(rendered.answers).toEqual(["land"]);
    act(() => rendered.root.unmount());
  });

  it("renders a discard-only local merge with Discard kept off Ctrl+1", () => {
    const rendered = originalRender(card("merge", decision(["discard"], ["Discard"])));
    const buttons = rendered.container.querySelectorAll(".acts button");
    expect(buttons).toHaveLength(1);
    expect(buttons[0].textContent).toContain("Discard");
    expect(buttons[0].textContent).toContain("Ctrl+2");
    act(() => rendered.root.unmount());
  });

  it("renders a note with Got it and answers with null", () => {
    const rendered = originalRender(card("note", { kind: "note" }));
    expect(rendered.container.textContent).toContain("NOTE");
    expect(rendered.container.textContent).toContain("Got it");
    expect(rendered.container.textContent).toContain("Ctrl+1");
    expect(rendered.container.querySelector("input")).toBeNull();
    clickButton(rendered.container, "Got it");
    expect(rendered.answers).toEqual([null]);
    act(() => rendered.root.unmount());
  });
});

describe("card bodies", () => {
  it("keeps HTML in a fully sandboxed frame with the strict CSP", () => {
    const body = '<p id="x">safe</p><script>parent.__ran=1</script><img src=x onerror="parent.__ran=1">';
    const rendered = originalRender(card("note", { kind: "note" }, body));
    const frame = rendered.container.querySelector("iframe");
    expect(frame).not.toBeNull();
    expect(frame?.getAttribute("sandbox")).toBe("");
    expect(frame?.srcdoc).toContain("default-src 'none'");
    expect(frame?.srcdoc).not.toContain("script-src");
    expect((window as unknown as { __ran?: number }).__ran).toBeUndefined();
    act(() => rendered.root.unmount());
  });

  it("keeps escaped plain text byte-for-byte inside the sandboxed frame document", () => {
    const rendered = originalRender(card("note", { kind: "note" }, "Use Vec&lt;T&gt;"));
    const frame = rendered.container.querySelector("iframe");
    expect(frame).not.toBeNull();
    expect(frame?.srcdoc).toContain("<body>Use Vec&lt;T&gt;</body>");
    act(() => rendered.root.unmount());
  });
});

describe("card tools", () => {
  it("maximizes and puts the card aside from its tool buttons", () => {
    const rendered = originalRender(card("decision", decision(["yes", "no"])));
    expect(rendered.container.querySelectorAll(".stack-layer")).toHaveLength(2);
    act(() => {
      rendered.container
        .querySelector('[aria-label="Maximize card"]')
        ?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
      rendered.container
        .querySelector('[aria-label="Put card aside"]')
        ?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(rendered.toggles).toBe(1);
    expect(rendered.asides).toBe(1);
    act(() => rendered.root.unmount());
  });

  it("shows a maximized card without the stack layers and offers restore", () => {
    const rendered = originalRender(card("merge", decision(["discard"], ["Discard"])), true);
    expect(rendered.container.querySelector(".card.maximized")).not.toBeNull();
    expect(rendered.container.querySelectorAll(".stack-layer")).toHaveLength(0);
    expect(rendered.container.querySelector('[aria-label="Restore card size"]')).not.toBeNull();
    act(() => rendered.root.unmount());
  });
});

describe("card text", () => {
  function withStyles(check: () => void) {
    const style = document.createElement("style");
    style.textContent = css;
    document.head.appendChild(style);
    try {
      check();
    } finally {
      style.remove();
    }
  }

  it("clamps a long title in the stack view and keeps the full text on hover", () => {
    withStyles(() => {
      const shown = { ...card("merge", decision(["merge"])), title: "long ".repeat(60) };
      const rendered = originalRender(shown);
      const heading = rendered.container.querySelector("h3");
      expect(heading?.getAttribute("title")).toBe(shown.title);
      const style = getComputedStyle(heading as Element);
      expect(style.getPropertyValue("-webkit-line-clamp")).toBe("2");
      expect(style.overflow).toBe("hidden");
      act(() => rendered.root.unmount());
    });
  });

  it("shows the full title when the card is maximized", () => {
    withStyles(() => {
      const shown = { ...card("merge", decision(["merge"])), title: "long ".repeat(60) };
      const rendered = originalRender(shown, true);
      const heading = rendered.container.querySelector("h3") as Element;
      const style = getComputedStyle(heading);
      expect(heading.textContent).toBe(shown.title);
      expect(style.getPropertyValue("-webkit-line-clamp")).toBe("none");
      expect(style.overflow).not.toBe("hidden");
      act(() => rendered.root.unmount());
    });
  });

  it("gives every card most of the window and keeps the dock lists at their full height", () => {
    withStyles(() => {
      const measure = (purpose: Card["purpose"], maximized = false) => {
        const rendered = originalRender(card(purpose, decision(["allow", "reject"])), maximized);
        rendered.container.className = maximized ? "stack maximized" : "stack";
        const list = document.createElement("div");
        list.className = "dock-list";
        rendered.container.after(list);
        const layer = rendered.container.querySelector(".stack-layer");
        const heights = {
          card: getComputedStyle(rendered.container.querySelector(".card") as Element).height,
          layer: layer && getComputedStyle(layer).height,
          listCap: getComputedStyle(list).maxHeight,
        };
        list.remove();
        act(() => rendered.root.unmount());
        return heights;
      };
      expect(window.innerHeight).toBe(768);
      expect(measure("decision")).toEqual({ card: "492px", layer: "492px", listCap: "280px" });
      expect(measure("permission")).toEqual({ card: "492px", layer: "492px", listCap: "280px" });
      expect(measure("permission", true)).toEqual({ card: "auto", layer: null, listCap: "280px" });
    });
  });
});

describe("cardAnswerForKey", () => {
  it("maps Ctrl keys for decision permission merge and note cards", () => {
    const plain = card("decision", decision(["yes", "no"]));
    const permission = card("permission", decision(["allow", "reject"]));
    const merge = card("merge", {
      kind: "decision",
      options: [
        { id: "land", label: "Land", recommended: true },
        { id: "discard", label: "Discard", recommended: false },
      ],
      answer: null,
      expiredAtMs: null,
    });
    const discardOnly = card("merge", decision(["discard"]));
    const note = card("note", { kind: "note" });
    expect(cardAnswerForKey(plain, 1)).toEqual({ optionId: "yes" });
    expect(cardAnswerForKey(plain, 2)).toEqual({ optionId: "no" });
    expect(cardAnswerForKey(permission, 1)).toEqual({ optionId: "allow" });
    expect(cardAnswerForKey(merge, 1)).toEqual({ optionId: "land" });
    expect(cardAnswerForKey(merge, 2)).toEqual({ optionId: "discard" });
    expect(cardAnswerForKey(discardOnly, 1)).toBeNull();
    expect(cardAnswerForKey(discardOnly, 2)).toEqual({ optionId: "discard" });
    expect(cardAnswerForKey(note, 1)).toEqual({ optionId: null });
    expect(cardAnswerForKey(note, 2)).toBeNull();
  });
});

describe("remember choice", () => {
  const permission = (rememberCommand: string | null): Card => ({
    ...card("permission", decision(["allow", "reject"], ["Allow once", "Reject"])),
    rememberCommand,
  });
  const choice = (container: HTMLElement) =>
    container.querySelector<HTMLButtonElement>(".remember-choice button");

  it("shows the exact command apart from the two answers and is never highlighted", () => {
    const rendered = originalRender(permission("cargo test --locked"));
    const button = choice(rendered.container);
    expect(rendered.container.querySelector(".remember-choice code")?.textContent).toBe("cargo test --locked");
    expect(rendered.container.querySelector(".remember-choice")?.textContent).toContain(
      "also runs code the crewmate has just written",
    );
    expect(button?.className).toBe("btn ghost small");
    expect(button?.hasAttribute("aria-keyshortcuts")).toBe(false);
    expect(button?.querySelector(".choice")).toBeNull();
    expect(document.activeElement).not.toBe(button);
    expect(rendered.container.querySelectorAll(".acts button")).toHaveLength(2);
    expect(rendered.container.querySelector(".btn.primary")).toBeNull();
    act(() => button?.click());
    expect(rendered.remembered).toEqual(["card-permission"]);
    expect(rendered.answers).toEqual([]);
    act(() => rendered.root.unmount());
  });

  it("gives no number key to the remember choice", () => {
    const shown = permission("npm test");
    const answers = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9].map((key) => cardAnswerForKey(shown, key)?.optionId ?? null);
    expect(answers).toEqual([null, "allow", "reject", null, null, null, null, null, null, null]);
  });

  it("is missing when the command cannot be remembered or the card is not a permission", () => {
    const plain = originalRender(permission(null));
    expect(choice(plain.container)).toBeNull();
    act(() => plain.root.unmount());
    const merge = originalRender({ ...card("merge", decision(["land"], ["Land"])), rememberCommand: "npm test" });
    expect(choice(merge.container)).toBeNull();
    act(() => merge.root.unmount());
  });
});
