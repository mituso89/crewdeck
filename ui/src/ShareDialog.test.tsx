// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Card, SharedCard, SharePreview } from "@contract";

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

import { CardDeck } from "./CardDeck";
import { answering, asked, askedKind } from "./testCore";

const preview: SharePreview = {
  account: "octo-tester",
  fileName: "card.md",
  description: "Card shared from crewdeck (card-1)",
  text: "# Which cache?\n\n<img src=x>\u202e Pick one.\n",
};

const shared: SharedCard = {
  cardId: "card-1",
  title: "Which cache?",
  projectName: "harbor",
  account: "octo-tester",
  url: "https://gist.github.com/abc123",
  sharedAtMs: 1,
};

const note: Card = {
  id: "card-1",
  taskId: "task",
  title: "Which cache?",
  bodyHtml: "<p>Pick one.</p>",
  shape: { kind: "note" },
  purpose: "note",
  createdAtMs: 1,
  resolvedAtMs: null,
};

let container: HTMLElement;
let root: Root;
let current: SharedCard | null;
let refusal: string | null;
let creating: string | null;
let sharingReply: Promise<void> | null;
let onWindowKey: ReturnType<typeof vi.fn<(event: KeyboardEvent) => void>>;

async function backend(command: string) {
  if (command === "mergeReview" || command === "mergeFiles") {
    return null;
  }
  if (command === "creatingLink") {
    return creating;
  }
  if (refusal !== null && command !== "cardSharing") {
    throw { message: refusal };
  }
  switch (command) {
    case "cardSharing":
      await sharingReply;
      return current ? { kind: "shared", shared: current } : { kind: "preview", preview };
    case "shareCard":
      current = shared;
      return shared;
    case "removeCardLink":
      current = null;
      return {};
  }
}

async function render(card: Card, sharingOn = true) {
  await act(async () => {
    root.render(
      <CardDeck
        card={card}
        taskKeyLabel="HA-1"
        stackDepth={1}
        maximized={false}
        leaving={false}
        enterMotion={null}
        note=""
        confirming={false}
        sharingOn={sharingOn}
        onConfirm={() => {}}
        onKeep={() => {}}
        onNoteChange={() => {}}
        onAnswer={() => {}}
        onAllowAndRemember={() => {}}
        onToggleMaximize={() => {}}
        onPutAside={() => {}}
      />,
    );
  });
}

function shareButton(): HTMLButtonElement | null {
  return container.querySelector('[aria-label="Share card as a link"]');
}

function dialog(): HTMLElement | null {
  return document.querySelector('[role="dialog"]');
}

async function press(label: string) {
  const button = [...(dialog()?.querySelectorAll("button") ?? [])].find((item) => item.textContent === label);
  expect(button, label).toBeDefined();
  await act(async () => button?.click());
}

async function open() {
  await render(note);
  await act(async () => shareButton()?.click());
}

function calls(command: string) {
  return invokeMock.mock.calls.filter((call) => askedKind(call) === command);
}

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  current = null;
  refusal = null;
  creating = null;
  sharingReply = null;
  invokeMock.mockReset();
  invokeMock.mockImplementation(answering(backend));
  onWindowKey = vi.fn();
  window.addEventListener("keydown", onWindowKey);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  window.removeEventListener("keydown", onWindowKey);
});

describe("Share", () => {
  it("is offered only for decision and note cards of a project with sharing on", async () => {
    const options = { kind: "decision" as const, options: [], answer: null, expiredAtMs: null };
    for (const [purpose, offered] of [
      ["note", true],
      ["decision", true],
      ["permission", false],
      ["merge", false],
    ] as const) {
      const card = { ...note, id: `card-${purpose}`, purpose, shape: purpose === "note" ? note.shape : options };
      await render(card);
      expect(shareButton() !== null, purpose).toBe(offered);
    }
    await render(note, false);
    expect(shareButton()).toBeNull();
  });

  it("shows the account and the exact text, and sends nothing until Create link", async () => {
    await open();

    const text = dialog()?.querySelector("pre");
    expect(text?.textContent).toBe("# Which cache?\n\n<img src=x>U+202E Pick one.\n");
    expect(text?.querySelector("img")).toBeNull();
    expect(dialog()?.textContent).toContain("GitHub account octo-tester");
    expect(dialog()?.textContent).toContain(preview.description);
    expect(calls("shareCard")).toHaveLength(0);

    await press("Cancel");
    expect(dialog()).toBeNull();
    expect(calls("shareCard")).toHaveLength(0);
  });

  it("creates the link from the shown preview, copies it and removes it", async () => {
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await open();

    await press("Create link");
    expect(calls("shareCard")).toEqual([asked("shareCard", { cardId: "card-1", preview })]);
    expect(dialog()?.textContent).toContain("https://gist.github.com/abc123");

    await press("Copy link");
    expect(writeText).toHaveBeenCalledWith("https://gist.github.com/abc123");
    expect(dialog()?.textContent).toContain("Copied");

    await press("Remove link");
    expect(calls("removeCardLink")).toEqual([asked("removeCardLink", { cardId: "card-1" })]);
    expect(dialog()?.textContent).toContain("Create link");
  });

  it("says why it failed and lets the user try again", async () => {
    await open();
    refusal = "GitHub did not answer in time";
    await press("Create link");
    expect(dialog()?.querySelector('[role="alert"]')?.textContent).toBe("GitHub did not answer in time");

    refusal = null;
    await press("Create link");
    expect(dialog()?.querySelector('[role="alert"]')).toBeNull();
    expect(dialog()?.textContent).toContain("https://gist.github.com/abc123");
  });

  it("offers to remove a link that GitHub never confirmed", async () => {
    current = { ...shared, url: null };
    await open();
    expect(dialog()?.textContent).toContain("GitHub did not confirm this link");
    await press("Remove link");
    expect(calls("removeCardLink")).toHaveLength(1);
  });

  it("waits for a link that is still being created, then shows it", async () => {
    let finish = () => {};
    sharingReply = new Promise((resolve) => {
      finish = resolve;
    });
    creating = "card-1";
    await open();
    expect(dialog()?.textContent).toContain("Creating link...");
    expect(dialog()?.textContent).not.toContain("GitHub did not confirm this link");
    expect([...(dialog()?.querySelectorAll("button") ?? [])].map((item) => item.textContent)).toEqual(["Close"]);

    current = shared;
    await act(async () => finish());
    expect(dialog()?.textContent).not.toContain("Creating link...");
    expect(dialog()?.textContent).toContain("https://gist.github.com/abc123");
    expect(dialog()?.textContent).toContain("Remove link");
  });

  it("keeps the normal loading text when no link of this card is being created", async () => {
    sharingReply = new Promise(() => {});
    for (const other of [null, "card-2"]) {
      creating = other;
      await open();
      expect(dialog()?.textContent).toContain("Preparing the preview");
      expect(dialog()?.textContent).not.toContain("Creating link...");
      await press("Close");
    }
  });

  it("keeps keys away from the card behind it and closes with Escape", async () => {
    await open();
    expect(document.activeElement).toBe(dialog());
    const key = (name: string, ctrlKey = false) =>
      act(async () => {
        document.activeElement?.dispatchEvent(
          new KeyboardEvent("keydown", { key: name, ctrlKey, bubbles: true, cancelable: true }),
        );
      });
    await key("1", true);
    expect(dialog()).not.toBeNull();
    await key("Escape");
    expect(dialog()).toBeNull();
    expect(onWindowKey).not.toHaveBeenCalled();
  });
});
