// @vitest-environment jsdom

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";

import type { Task } from "@contract";

import { TaskBoard } from "./TaskBoard";

const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "style.css"), "utf8");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function task(state: Task["state"], number: number): Task {
  return {
    id: `${state}-${number}`,
    projectId: "p",
    title: `Task ${number}`,
    brief: "",
    state,
    number,
    createdAtMs: 1,
    updatedAtMs: number,
  };
}

let root: Root | null = null;
let style: HTMLStyleElement | null = null;

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  style?.remove();
  style = null;
  document.body.innerHTML = "";
});

function mountBoard(tasks: Task[]): HTMLElement {
  style = document.createElement("style");
  style.textContent = css;
  document.head.appendChild(style);
  const container = document.createElement("div");
  document.body.appendChild(container);
  const created = createRoot(container);
  root = created;
  act(() =>
    created.render(
      <TaskBoard
        tasks={tasks}
        keyOf={(t) => `CR-${t.number}`}
        projectNameOf={() => "harbor"}
        isWithTester={() => false}
        now={3 * 3_600_000}
        onClose={() => {}}
        onOpen={() => {}}
        onMoved={() => {}}
      />,
    ),
  );
  return container;
}

function stretchesToContainer(element: Element): boolean {
  const style = getComputedStyle(element);
  return (
    (style.position === "absolute" || style.position === "fixed") &&
    style.top !== "auto" &&
    style.bottom !== "auto" &&
    style.height === "auto"
  );
}

describe("TaskBoard", () => {
  it("sizes the board to its rows instead of the stack, which has no height of its own", () => {
    const container = mountBoard([task("waiting", 1), task("running", 2), task("queued", 3), task("done", 4)]);
    const stack = container.querySelector(".stack")!;
    const board = container.querySelector(".card.board")!;

    expect(stack.classList.contains("maximized")).toBe(false);
    expect(getComputedStyle(stack).height).toBe("auto");
    expect(stretchesToContainer(board)).toBe(false);
    expect(getComputedStyle(board).maxHeight).not.toBe("none");

    const body = board.querySelector(".board-body")!;
    const labels = Array.from(body.querySelectorAll(".board-label"), (label) => label.textContent);
    expect(labels).toEqual(["Waiting on you", "Queued · 1", "Working · 1", "Done · 1"]);
    expect(body.querySelectorAll(".board-row")).toHaveLength(4);
  });

  it("shows the project and the time since the last change on every row", () => {
    const container = mountBoard([task("waiting", 1), { ...task("failed", 2), updatedAtMs: 2 * 3_600_000 }]);
    const rows = Array.from(container.querySelectorAll(".board-row"));
    expect(rows.map((row) => row.querySelector(".board-project")?.textContent)).toEqual(["harbor", "harbor"]);
    expect(rows.map((row) => row.querySelector(".board-age")?.textContent)).toEqual(["2h", "1h"]);
    expect(rows[1].querySelector(".board-outcome")?.textContent).toBe("failed");
  });

  it("lets every column shrink below its longest title", () => {
    const container = mountBoard([{ ...task("done", 1), title: "long ".repeat(40) }]);
    const columns = getComputedStyle(container.querySelector(".board-columns")!).gridTemplateColumns;
    expect(columns).toBe("repeat(3, minmax(0px, 1fr))");
    expect(getComputedStyle(container.querySelector(".board-text")!).minWidth).toBe("0px");
  });

  it("leaves other maximized cards filling the maximized stack", () => {
    const container = mountBoard([task("running", 1)]);
    const stack = document.createElement("div");
    stack.className = "stack maximized";
    const card = document.createElement("article");
    card.className = "card maximized";
    stack.appendChild(card);
    container.appendChild(stack);

    expect(stretchesToContainer(card)).toBe(true);
  });
});
