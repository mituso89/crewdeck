// @vitest-environment jsdom

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";

import type { Card, Conversation } from "@contract";

import { ConversationView, DeckBar, DeckList, type DeckView } from "./DeckViews";

const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "style.css"), "utf8");

function card(id: string, purpose: Card["purpose"] = "decision", resolvedAtMs: number | null = null): Card {
  return {
    id,
    taskId: "task",
    title: `${id} title`,
    bodyHtml: "",
    shape:
      purpose === "note"
        ? { kind: "note" }
        : { kind: "decision", options: [{ id: "yes", label: "Yes", recommended: true }], answer: resolvedAtMs ? "yes" : null, expiredAtMs: null },
    purpose,
    createdAtMs: new Date(2026, 11, 21, 9, 30).getTime(),
    resolvedAtMs,
  };
}

const now = new Date(2026, 11, 21, 18, 0).getTime();

function mount(element: ReactElement): { container: HTMLElement; root: Root } {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => root.render(element));
  return { container, root };
}

function click(container: HTMLElement, selector: string) {
  const target = container.querySelector(selector);
  expect(target, selector).not.toBeNull();
  act(() => {
    target?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  });
}

afterEach(() => {
  document.body.innerHTML = "";
});

describe("a card that lands several tasks", () => {
  const shared: Card = { ...card("shared", "merge"), taskId: "1", together: ["1", "2"] };
  const names = {
    keyOfTaskId: (id: string) => `CR-${id}`,
    taskTitleOf: () => "Only the first task",
    now,
    onOpen: () => {},
  };

  it("names all its tasks in the list instead of the title of one", () => {
    const { container } = mount(<DeckList waiting={[shared]} aside={[]} seen={new Set()} {...names} />);
    expect(container.querySelector(".deck-row-title")?.textContent).toBe("shared title CR-1, CR-2");
  });

  it("names all its tasks in the conversation", () => {
    const conversation: Conversation = { messages: [], cards: [shared] };
    const { container } = mount(<ConversationView conversation={conversation} openIds={new Set()} {...names} />);
    expect(container.querySelector(".thread-card .key")?.textContent).toBe("CR-1, CR-2");
  });
});

interface BarCalls {
  views: DeckView[];
  pages: Array<1 | -1>;
}

function renderBar(props: Partial<Parameters<typeof DeckBar>[0]> = {}) {
  const calls: BarCalls = { views: [], pages: [] };
  const mounted = mount(
    <DeckBar
      view="stack"
      position={2}
      total={4}
      newCount={0}
      newAhead={false}
      newBehind={false}
      asideCount={0}
      delayed={false}
      hidden={false}
      onView={(view) => calls.views.push(view)}
      onPage={(direction) => calls.pages.push(direction)}
      {...props}
    />,
  );
  return { ...mounted, calls };
}

describe("DeckBar", () => {
  it("switches between the list, stack and conversation views with stack marked as current", () => {
    const { container, calls } = renderBar();
    expect(container.querySelector('[aria-label="Card stack"]')?.getAttribute("aria-pressed")).toBe("true");
    click(container, '[aria-label="Card list"]');
    click(container, '[aria-label="Conversation"]');
    click(container, '[aria-label="Card stack"]');
    expect(calls.views).toEqual(["list", "conversation", "stack"]);
  });

  it("pages through the stack and shows the position", () => {
    const { container, calls } = renderBar();
    expect(container.textContent).toContain("2 / 4");
    click(container, '[aria-label="Previous card"]');
    click(container, '[aria-label="Next card"]');
    expect(calls.pages).toEqual([-1, 1]);
  });

  it("shows the N NEW badge with a dot on the arrow that leads to the new cards", () => {
    const ahead = renderBar({ newCount: 3, newAhead: true });
    expect(ahead.container.querySelector(".new")?.textContent).toBe("3 NEW");
    expect(ahead.container.querySelector('[aria-label="Next card"] .unseen-dot')).not.toBeNull();
    expect(ahead.container.querySelector('[aria-label="Previous card"] .unseen-dot')).toBeNull();
    act(() => ahead.root.unmount());
    const behind = renderBar({ newCount: 1, newBehind: true });
    expect(behind.container.querySelector('[aria-label="Previous card"] .unseen-dot')).not.toBeNull();
    expect(behind.container.querySelector('[aria-label="Next card"] .unseen-dot')).toBeNull();
  });

  it("hides the badge when nothing is new", () => {
    const { container } = renderBar();
    expect(container.querySelector(".new")).toBeNull();
    expect(container.querySelector(".unseen-dot")).toBeNull();
  });

  it("offers the put aside pile, which opens the list", () => {
    const { container, calls } = renderBar({ asideCount: 2 });
    expect(container.textContent).toContain("2 put aside");
    click(container, ".aside-link");
    expect(calls.views).toEqual(["list"]);
  });

  it("shows a count instead of the pager outside the stack view", () => {
    const { container } = renderBar({ view: "list", asideCount: 1 });
    expect(container.querySelector('[aria-label="Next card"]')).toBeNull();
    expect(container.textContent).toContain("4 cards waiting");
    expect(container.querySelector(".aside-link")).toBeNull();
  });
});

describe("DeckList", () => {
  it("lists each waiting card with its kind, task key, title, task and time, and the cards put aside", () => {
    const opened: string[] = [];
    const { container } = mount(
      <DeckList
        waiting={[card("a"), card("b", "note")]}
        aside={[card("c", "merge")]}
        seen={new Set(["a"])}
        keyOfTaskId={() => "CR-7"}
        taskTitleOf={() => "Fix the flaky test"}
        now={now}
        onOpen={(id) => opened.push(id)}
      />,
    );
    const rows = [...container.querySelectorAll(".deck-row")];
    expect(rows).toHaveLength(3);
    expect(rows[0].textContent).toContain("DECISION");
    expect(rows[0].textContent).toContain("CR-7");
    expect(rows[0].textContent).toContain("a title");
    expect(rows[0].textContent).toContain("Fix the flaky test");
    expect(rows[0].textContent).toContain("09:30");
    expect(rows[0].querySelector(".row-new.on")).toBeNull();
    expect(rows[1].querySelector(".row-new.on")).not.toBeNull();
    expect(container.textContent).toContain("Put aside");
    expect(rows[2].getAttribute("aria-label")).toBe("Bring back c title");
    click(container, '[aria-label="Open b title"]');
    click(container, '[aria-label="Bring back c title"]');
    expect(opened).toEqual(["b", "c"]);
  });
});

describe("ConversationView", () => {
  it("shows the person's words as bubbles, replies as plain lines, cards as chip rows and answers", () => {
    const sent = new Date(2026, 11, 21, 9, 0).getTime();
    const conversation: Conversation = {
      messages: [
        { messageId: "m", projectId: "p", text: "fix the test", sentAtMs: sent, handledAtMs: sent + 1000, reply: "On it." },
      ],
      cards: [card("done", "decision", sent + 60 * 60_000), card("open")],
    };
    const opened: string[] = [];
    const { container } = mount(
      <ConversationView
        conversation={conversation}
        openIds={new Set(["open"])}
        keyOfTaskId={() => "CR-2"}
        now={now}
        onOpen={(id) => opened.push(id)}
      />,
    );
    expect(container.querySelector(".thread-day")?.textContent).toBe("Today");
    expect(container.querySelector(".thread-said")?.textContent).toBe("fix the test");
    expect(container.querySelector(".thread-replied")?.textContent).toBe("On it.");
    expect(container.querySelectorAll(".thread-card")).toHaveLength(2);
    expect(container.querySelector(".thread-answered")?.textContent).toBe('Chose "Yes"');
    expect(container.querySelector<HTMLButtonElement>('[aria-label="done title"]')?.disabled).toBe(true);
    click(container, '[aria-label="Open open title"]');
    expect(opened).toEqual(["open"]);
  });

  it.each(["permission", "decision", "merge", "note"] as const)(
    "keeps a %s card with a long title and task key on one line, cutting only the title",
    (purpose) => {
      const style = document.createElement("style");
      style.textContent = css;
      document.head.appendChild(style);
      try {
        const long = { ...card("long", purpose), title: "Rewrite the importer ".repeat(20).trim() };
        const { container } = mount(
          <ConversationView
            conversation={{ messages: [], cards: [long] }}
            openIds={new Set(["long"])}
            keyOfTaskId={() => "DE-123456"}
            now={now}
            onOpen={() => {}}
          />,
        );
        const row = container.querySelector<HTMLElement>(".thread-card");
        const [chip, title, key] = [...(row?.children ?? [])].map((part) => getComputedStyle(part));
        expect(row?.lastElementChild?.textContent).toBe("DE-123456");
        expect(chip.flexShrink).toBe("0");
        expect(chip.whiteSpace).toBe("nowrap");
        expect(key.flexShrink).toBe("0");
        expect(key.whiteSpace).toBe("nowrap");
        expect(title.minWidth).toBe("0px");
        expect(title.overflow).toBe("hidden");
        expect(title.textOverflow).toBe("ellipsis");
        expect(title.whiteSpace).toBe("nowrap");
      } finally {
        style.remove();
      }
    },
  );

  it("says when nothing has been said yet", () => {
    const { container } = mount(
      <ConversationView
        conversation={{ messages: [], cards: [] }}
        openIds={new Set()}
        keyOfTaskId={() => "CR-1"}
        now={now}
        onOpen={() => {}}
      />,
    );
    expect(container.textContent).toContain("Nothing said yet.");
  });
});
