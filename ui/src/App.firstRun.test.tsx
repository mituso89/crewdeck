// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { SettingsView, Snapshot } from "@contract";

import { App } from "./App";
import { onNotificationsChanged, onStoreChanged, settings, snapshot, submitText } from "./ipc";

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return {
    ...original,
    snapshot: vi.fn(),
    checkNotifications: vi.fn(() => Promise.resolve()),
    onNotificationsChanged: vi.fn(),
    onStoreChanged: vi.fn(),
    settings: vi.fn(),
    submitText: vi.fn(),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const empty: Snapshot = {
  lastSeq: 0,
  projects: [],
  tasks: [],
  taskKeys: [],
  openCards: [],
  activity: [],
  exchange: null,
};

const withProject: Snapshot = {
  ...empty,
  projects: [{ id: "project-1", name: "crewdeck", repoPath: "/repo", care: "default", workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "devin", createdAtMs: 0 }],
};

const settingsView: SettingsView = {
  anthropicKey: null,
  projects: [],
  rememberedCommands: [],
  projectChecks: [],
  secondTargets: [],
  ticketSettings: [],
  sharedCards: [],
  crewModels: [{ agent: "devin", model: "swe-2" }],
  notifyCards: true,
  stayAwake: true,
  notificationProblem: null,
  letComputersIn: false,
  insideWsl: false,
};

let root: Root | null = null;

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function renderApp(): Promise<HTMLElement> {
  const container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root?.render(<App />);
  });
  await flush();
  return container;
}

async function click(element: Element | null | undefined) {
  await act(async () => {
    element?.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
  });
  await flush();
}

async function press(key: string) {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  });
  await flush();
}

function addProjectPill(container: HTMLElement): HTMLButtonElement | undefined {
  return [...container.querySelectorAll("button")].find(
    (button) => button.textContent === "Add a project to start",
  );
}

function activeSection(container: HTMLElement): string | null | undefined {
  return container.querySelector(".settings-nav-item.active")?.textContent;
}

beforeEach(() => {
  vi.mocked(snapshot).mockResolvedValue(empty);
  vi.mocked(onNotificationsChanged).mockResolvedValue(() => {});
  vi.mocked(onStoreChanged).mockResolvedValue(() => {});
  vi.mocked(settings).mockResolvedValue(settingsView);
  vi.mocked(submitText).mockResolvedValue({} as Awaited<ReturnType<typeof submitText>>);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("a used crewdeck without a project", () => {
  it("is one focusable button that opens the Projects section of settings", async () => {
    const container = await renderApp();
    const pill = addProjectPill(container);
    expect(pill?.disabled).toBe(false);
    expect(pill?.classList.contains("btn")).toBe(true);
    expect(container.querySelector(".input")).toBeNull();
    expect(container.querySelector(".first-start")).toBeNull();
    act(() => pill?.focus());
    expect(document.activeElement).toBe(pill);

    await click(pill);
    expect(activeSection(container)).toBe("Projects");
    expect(container.querySelector(".settings-section-heading")?.textContent).toBe("Projects");
  });

  it("still opens settings at General from the gear button after a visit to Projects", async () => {
    const container = await renderApp();
    await click(addProjectPill(container));
    await press("Escape");
    await click(container.querySelector('button[aria-label="Settings"]'));
    expect(activeSection(container)).toBe("General");
  });

  it("turns into the message box once a project exists", async () => {
    const container = await renderApp();
    await click(addProjectPill(container));
    vi.mocked(snapshot).mockResolvedValue(withProject);
    await press("Escape");
    expect(addProjectPill(container)).toBeUndefined();
    const input = container.querySelector<HTMLTextAreaElement>(".input textarea");
    expect(input?.disabled).toBe(false);
    expect(input?.placeholder).toBe("Give your assistant a task");
  });
});

describe("input pill with a project", () => {
  it("has no attach icon and sends the typed task", async () => {
    vi.mocked(snapshot).mockResolvedValue(withProject);
    const container = await renderApp();
    expect(container.querySelectorAll(".input svg")).toHaveLength(1);
    expect(container.querySelector('.input button[aria-label="Send"] svg')).not.toBeNull();

    const input = container.querySelector<HTMLTextAreaElement>(".input textarea");
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(input, "Fix the build");
      input?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(container.querySelector('.input button[aria-label="Send"]'));
    expect(submitText).toHaveBeenCalledWith({ projectId: "project-1", text: "Fix the build" });
  });

  async function write(field: HTMLTextAreaElement, text: string) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(field, text);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  async function enter(field: HTMLTextAreaElement, init: KeyboardEventInit = {}): Promise<boolean> {
    const event = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, ...init });
    await act(async () => {
      field.dispatchEvent(event);
    });
    await flush();
    return event.defaultPrevented;
  }

  it("sends every line on Enter, and leaves modified Enter and composition to the field", async () => {
    vi.mocked(snapshot).mockResolvedValue(withProject);
    const container = await renderApp();
    const field = container.querySelector<HTMLTextAreaElement>(".input textarea")!;
    const list = "Please do:\n- fix the build\n- add a test";
    await write(field, list);
    expect(field.value).toBe(list);
    expect(await enter(field, { shiftKey: true })).toBe(false);
    expect(await enter(field, { ctrlKey: true })).toBe(false);
    expect(await enter(field, { altKey: true })).toBe(false);
    expect(await enter(field, { metaKey: true })).toBe(false);
    expect(await enter(field, { isComposing: true })).toBe(false);
    expect(await enter(field, { keyCode: 229 })).toBe(false);
    expect(submitText).not.toHaveBeenCalled();
    expect(await enter(field)).toBe(true);
    expect(submitText).toHaveBeenCalledExactlyOnceWith({ projectId: "project-1", text: list });
    expect(field.value).toBe("");
  });

  it("grows with its text up to six lines and makes room above", async () => {
    vi.mocked(snapshot).mockResolvedValue(withProject);
    const container = await renderApp();
    const field = container.querySelector<HTMLTextAreaElement>(".input textarea")!;
    Object.defineProperty(field, "scrollHeight", { get: () => 22 * field.value.split("\n").length });
    const grow = () => container.querySelector<HTMLElement>(".win")?.style.getPropertyValue("--input-grow");
    await write(field, "one\ntwo\nthree");
    expect(field.style.height).toBe("66px");
    expect(grow()).toBe("44px");
    await write(field, "line\n".repeat(20));
    expect(field.style.height).toBe("132px");
    await write(field, "");
    expect(field.style.height).toBe("22px");
    expect(grow()).toBe("0px");
  });

  it("gives the room back when the only project is removed", async () => {
    vi.mocked(snapshot).mockResolvedValue(withProject);
    const container = await renderApp();
    const field = container.querySelector<HTMLTextAreaElement>(".input textarea")!;
    Object.defineProperty(field, "scrollHeight", { get: () => 132 });
    const grow = () => container.querySelector<HTMLElement>(".win")?.style.getPropertyValue("--input-grow");
    await write(field, "one\ntwo\nthree\nfour\nfive\nsix");
    expect(grow()).toBe("110px");
    await click(container.querySelector('button[aria-label="Settings"]'));
    vi.mocked(snapshot).mockResolvedValue(empty);
    await press("Escape");
    expect(addProjectPill(container)).toBeDefined();
    expect(grow()).toBe("0px");
  });

  it("gives up focus on Escape", async () => {
    vi.mocked(snapshot).mockResolvedValue(withProject);
    const container = await renderApp();
    const field = container.querySelector<HTMLTextAreaElement>(".input textarea")!;
    act(() => field.focus());
    await press("Escape");
    expect(document.activeElement).not.toBe(field);
  });
});
