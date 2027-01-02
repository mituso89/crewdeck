// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Exchange, Project, Snapshot, Task, TaskRecord } from "@contract";

import { App } from "./App";
import { onStoreChanged, otherComputers, sendToComputer, snapshot, submitText, taskRecord, waitingMessages } from "./ipc";
import { LAST_PROJECT_KEY } from "./useMessageProject";

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return { ...original, snapshot: vi.fn(), onStoreChanged: vi.fn(), submitText: vi.fn(), taskRecord: vi.fn(), otherComputers: vi.fn(), sendToComputer: vi.fn(), waitingMessages: vi.fn() };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function project(id: string, name = id, repoPath = `/repos/${id}`): Project {
  return { id, name, repoPath, care: "default", workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "devin", createdAtMs: 0 };
}

const alpha = project("alpha");
const beta = project("beta");
const gamma = project("gamma");

function snap(projects: Project[], extra: Partial<Snapshot> = {}): Snapshot {
  return { lastSeq: 1, projects, tasks: [], taskKeys: [], openCards: [], activity: [], exchange: null, ...extra };
}

let root: Root | null = null;
let container: HTMLElement;
let storeChanged: () => void = () => {};

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function start(next: Snapshot) {
  vi.mocked(snapshot).mockResolvedValue(next);
  act(() => root?.unmount());
  document.body.innerHTML = "";
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root?.render(<App />));
  await flush();
}

async function change(next: Snapshot) {
  vi.mocked(snapshot).mockResolvedValue(next);
  await act(async () => storeChanged());
  await flush();
}

const field = () => container.querySelector<HTMLTextAreaElement>(".input textarea")!;
const picker = () => container.querySelector<HTMLButtonElement>(".input button.choice");
const named = () => container.querySelector(".message-project-label")?.textContent;
const described = () => document.getElementById(field().getAttribute("aria-describedby")!)?.textContent;
const spoken = () => container.querySelector('.input [role="status"]')?.textContent;

async function write(text: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(field(), text);
    field().dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function press(target: Element, key: string): Promise<boolean> {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
  await act(async () => {
    target.dispatchEvent(event);
  });
  await flush();
  return event.defaultPrevented;
}

const options = () => [...container.querySelectorAll<HTMLElement>('.input [role="option"]')];
const highlighted = () => document.getElementById(picker()!.getAttribute("aria-activedescendant") ?? "")?.textContent;

async function pick(name: string) {
  await act(async () => picker()!.click());
  await act(async () => options().find((option) => option.textContent === name)!.click());
}

beforeEach(() => {
  window.localStorage.clear();
  vi.mocked(onStoreChanged).mockImplementation((handler) => {
    storeChanged = () => handler({ lastSeq: 2 });
    return Promise.resolve(() => {});
  });
  vi.mocked(otherComputers).mockResolvedValue([]);
  vi.mocked(waitingMessages).mockResolvedValue([]);
  vi.mocked(submitText).mockResolvedValue({} as Awaited<ReturnType<typeof submitText>>);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("project in the message box", () => {
  it("names the only project as plain text", async () => {
    await start(snap([alpha]));
    expect(named()).toBe("alpha");
    expect(described()).toBe("Goes to project alpha");
    expect(picker()).toBeNull();
    expect(container.querySelectorAll(".input button")).toHaveLength(1);
  });

  it("starts with the first project and sends to the picked one", async () => {
    await start(snap([alpha, beta]));
    expect(named()).toBe("alpha");
    expect(picker()?.getAttribute("aria-label")).toBe("Project for this message");
    await write("Fix it");
    await pick("beta");
    expect(named()).toBe("beta");
    expect(described()).toBe("Goes to project beta");
    expect(field().value).toBe("Fix it");
    await press(field(), "Enter");
    expect(submitText).toHaveBeenCalledExactlyOnceWith({ projectId: "beta", text: "Fix it" });
    expect(spoken()).toBe("Sent to beta");
    expect(named()).toBe("beta");
  });

  it("sends a text once when Enter is pressed again before it was taken", async () => {
    let taken: () => void = () => {};
    vi.mocked(submitText).mockReturnValue(
      new Promise((resolve) => {
        taken = () => resolve({} as Awaited<ReturnType<typeof submitText>>);
      }),
    );
    await start(snap([alpha]));
    await write("Fix it");
    await press(field(), "Enter");
    await press(field(), "Enter");
    await write("Fix it, then test it");
    await act(async () => taken());
    await flush();
    expect(submitText).toHaveBeenCalledExactlyOnceWith({ projectId: "alpha", text: "Fix it" });
    expect(field().value).toBe("Fix it, then test it");
  });

  it("says that a message waits when the computer of its project is out of reach", async () => {
    const mini = { id: "mini", name: "mac-mini", reachable: false, takenOver: false, seenAtMs: 1, snapshot: snap([beta]) };
    vi.mocked(otherComputers).mockResolvedValue([mini]);
    vi.mocked(sendToComputer).mockResolvedValue("waits");
    await start(snap([alpha]));
    await pick("beta (mac-mini)");
    await write("Fix it");
    await press(field(), "Enter");
    expect(sendToComputer).toHaveBeenCalledExactlyOnceWith({
      computerId: "mini",
      message: { projectId: "beta", text: "Fix it" },
    });
    expect(submitText).not.toHaveBeenCalled();
    const waits = "Your message waits here. It is sent as soon as mac-mini can take it.";
    expect(container.querySelector(".receipt")?.textContent).toBe(waits);
    expect(spoken()).toBe(waits);
    expect(field().value).toBe("");
  });

  it("keeps the last project sent to over a restart, but not one only looked at", async () => {
    await start(snap([alpha, beta, gamma]));
    await pick("beta");
    await write("Fix it");
    await press(field(), "Enter");
    await pick("gamma");
    await start(snap([alpha, beta, gamma]));
    expect(named()).toBe("beta");
  });

  it("keeps the last project when sending fails", async () => {
    vi.mocked(submitText).mockRejectedValue(new Error("no"));
    await start(snap([alpha, beta]));
    await pick("beta");
    await write("Fix it");
    await press(field(), "Enter");
    expect(window.localStorage.getItem(LAST_PROJECT_KEY)).toBeNull();
    expect(field().value).toBe("Fix it");
    expect(named()).toBe("beta");
  });

  it("does not change while text is in the box when projects come and go", async () => {
    await start(snap([beta]));
    await write("Fix it");
    await change(snap([alpha, beta]));
    expect(named()).toBe("beta");
    await press(field(), "Enter");
    expect(submitText).toHaveBeenCalledWith({ projectId: "beta", text: "Fix it" });
  });

  it("falls back and says so when the chosen project is removed, and stays there if it returns", async () => {
    window.localStorage.setItem(LAST_PROJECT_KEY, "beta");
    await start(snap([alpha, beta, gamma]));
    await pick("gamma");
    await write("Fix it");
    await change(snap([alpha, beta]));
    const notice = "gamma was removed. Messages now go to beta.";
    expect(named()).toBe("beta");
    expect(container.querySelector(".receipt")?.textContent).toBe(notice);
    expect(spoken()).toBe(notice);
    expect(field().value).toBe("Fix it");
    await change(snap([alpha, beta, gamma]));
    expect(named()).toBe("beta");
  });

  it("falls back to the first project when the remembered one is gone", async () => {
    window.localStorage.setItem(LAST_PROJECT_KEY, "gone");
    await start(snap([alpha, beta]));
    expect(named()).toBe("alpha");
    expect(container.querySelector(".receipt")?.textContent).toBe("");
  });

  it("chooses by keyboard and returns to the text", async () => {
    await start(snap([alpha, beta, gamma]));
    await write("Fix it");
    act(() => picker()!.focus());
    await press(picker()!, "ArrowDown");
    expect(picker()!.getAttribute("aria-expanded")).toBe("true");
    expect(highlighted()).toBe("alpha");
    await press(picker()!, "End");
    await press(picker()!, "ArrowUp");
    expect(highlighted()).toBe("beta");
    expect(named()).toBe("alpha");
    expect(await press(picker()!, "Enter")).toBe(true);
    expect(options()).toHaveLength(0);
    expect(named()).toBe("beta");
    expect(document.activeElement).toBe(field());
    expect(field().value).toBe("Fix it");
    expect(submitText).not.toHaveBeenCalled();
  });

  it("closes without choosing on Escape or when focus leaves", async () => {
    await start(snap([alpha, beta]));
    await act(async () => picker()!.click());
    await press(picker()!, "ArrowDown");
    await press(picker()!, "Escape");
    expect(options()).toHaveLength(0);
    expect(document.activeElement).toBe(picker());
    await act(async () => picker()!.click());
    await press(picker()!, "ArrowDown");
    act(() => field().focus());
    expect(options()).toHaveLength(0);
    expect(named()).toBe("alpha");
  });

  it("closes on a second click where a mouse press would take focus off the button", async () => {
    await start(snap([alpha, beta]));
    const click = async () => {
      const press = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
      await act(async () => {
        if (picker()!.dispatchEvent(press)) {
          picker()!.blur();
        }
      });
      await act(async () => picker()!.click());
      return press.defaultPrevented;
    };
    expect(await click()).toBe(true);
    expect(options()).toHaveLength(2);
    expect(document.activeElement).toBe(picker());
    expect(await click()).toBe(true);
    expect(options()).toHaveLength(0);
    expect(named()).toBe("alpha");
  });

  it("keeps plain keys in the picker away from the app's single key commands", async () => {
    await start(snap([alpha, beta]));
    const heard = vi.fn();
    window.addEventListener("keydown", heard);
    act(() => picker()!.focus());
    await press(picker()!, "b");
    await press(picker()!, "ArrowDown");
    await press(picker()!, "Escape");
    window.removeEventListener("keydown", heard);
    expect(heard).not.toHaveBeenCalled();
  });

  it("returns to the text after a mouse pick", async () => {
    await start(snap([alpha, beta]));
    await pick("beta");
    expect(named()).toBe("beta");
    expect(document.activeElement).toBe(field());
  });

  it("tells projects with the same name apart", async () => {
    await start(snap([project("a", "api", "/work/api"), project("b", "api", "/home/api")]));
    expect(picker()?.title).toBe("api (work)");
    expect(named()).toBe("api(work)");
    await act(async () => picker()!.click());
    expect(options().map((option) => option.textContent)).toEqual(["api (work)", "api (home)"]);
  });

  it("names the project of the sent message above the box", async () => {
    const exchange: Exchange = { messageId: "m", projectId: "beta", text: "Fix it", sentAtMs: Date.now() };
    await start(snap([alpha, beta], { exchange }));
    expect(container.querySelector(".exchange-project")?.textContent).toBe("Sent to beta");
  });

  it("sends a request on a task to the task's project, whatever the picker says", async () => {
    const task: Task = {
      id: "t", projectId: "alpha", title: "Old work", brief: "b", state: "running", number: 1, createdAtMs: 0, updatedAtMs: 0,
    };
    vi.mocked(taskRecord).mockResolvedValue({
      task, sessions: [], cards: [], events: [], startedAgainAs: [],
    } as unknown as TaskRecord);
    await start(snap([alpha, beta], { tasks: [task], taskKeys: [{ taskId: "t", key: "AL-1" }] }));
    await pick("beta");
    await act(async () => container.querySelector<HTMLButtonElement>('button[aria-label="Task board"]')?.click());
    await act(async () => container.querySelector<HTMLButtonElement>(".board .row-open")?.click());
    await flush();
    const retry = [...container.querySelectorAll<HTMLButtonElement>(".record-acts button")].find((button) => !button.disabled);
    vi.mocked(submitText).mockReturnValue(new Promise(() => {}));
    await act(async () => retry?.click());
    await act(async () => retry?.click());
    await flush();
    expect(submitText).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ projectId: "alpha" }));
    expect(named()).toBe("beta");
    expect(window.localStorage.getItem(LAST_PROJECT_KEY)).toBeNull();
  });
});
