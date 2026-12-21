// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";

import type { Card, CardShape, DecisionOption } from "@contract";

import { CardDeck } from "./CardDeck";
import { cardAnswerForKey } from "./cardKeys";
import { readFileSync } from "node:fs";

const cssText = readFileSync("src/style.css", "utf8");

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
}

function renderCard(shown: Card, maximized = false): Rendered {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  const answers: Array<string | null> = [];
  act(() => {
    root.render(
      <CardDeck
        card={shown}
        taskKeyLabel="CR-1"
        position={1}
        total={1}
        newCount={0}
        stackDepth={1}
        maximized={maximized}
        leaving={false}
        enterMotion={null}
        note=""
        onNoteChange={() => {}}
        onAnswer={(_card, optionId) => answers.push(optionId)}
        onPage={() => {}}
        onToggleMaximize={() => {}}
        onPutAside={() => {}}
      />,
    );
  });
  return { container, root, answers };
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

  it("renders a discard-only local merge with Discard as Ctrl+1", () => {
    const rendered = originalRender(card("merge", decision(["discard"], ["Discard"])));
    const buttons = rendered.container.querySelectorAll(".acts button");
    expect(buttons).toHaveLength(1);
    expect(buttons[0].textContent).toContain("Discard");
    expect(buttons[0].textContent).toContain("Ctrl+1");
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

describe("card layout", () => {
  it("keeps the pager inside the deck stack so it aligns with the card edge away from the breathing ring", () => {
    const style = document.createElement("style");
    style.textContent = cssText;
    document.head.appendChild(style);
    const rendered = originalRender(card("decision", decision(["yes", "no"])));
    const pager = rendered.container.querySelector<HTMLElement>(".stack > .pager");
    expect(pager).not.toBeNull();
    expect(getComputedStyle(pager as HTMLElement).right).toBe("0px");
    expect(getComputedStyle(pager as HTMLElement).top).toBe("calc(100% + 16px)");
    style.remove();
    act(() => rendered.root.unmount());
  });

  it("reserves enough maximized-card height for the exchange and input below", () => {
    const style = document.createElement("style");
    style.textContent = cssText;
    document.head.appendChild(style);
    const rendered = originalRender(card("decision", decision(["yes", "no"])), true);
    const maximizedCard = rendered.container.querySelector<HTMLElement>(".card.maximized");
    expect(maximizedCard).not.toBeNull();
    const height = Number.parseFloat(getComputedStyle(maximizedCard as HTMLElement).height);
    expect(Number.isFinite(height), "computed maximized height is a pixel length").toBe(true);
    expect(window.innerHeight - height).toBeGreaterThanOrEqual(240);
    style.remove();
    act(() => rendered.root.unmount());
  });
});

describe("cardAnswerForKey", () => {
  it("maps Ctrl keys for decision permission merge and note cards", () => {
    const plain = card("decision", decision(["yes", "no"]));
    const permission = card("permission", decision(["allow", "reject"]));
    const merge = card("merge", decision(["merge", "decline"]));
    const note = card("note", { kind: "note" });
    expect(cardAnswerForKey(plain, 1)).toEqual({ optionId: "yes" });
    expect(cardAnswerForKey(plain, 2)).toEqual({ optionId: "no" });
    expect(cardAnswerForKey(permission, 1)).toEqual({ optionId: "allow" });
    expect(cardAnswerForKey(merge, 1)).toEqual({ optionId: "merge" });
    expect(cardAnswerForKey(note, 1)).toEqual({ optionId: null });
    expect(cardAnswerForKey(note, 2)).toBeNull();
  });
});
