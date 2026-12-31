// @vitest-environment jsdom

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AgentStatus, AgentStatusView, Project, SettingsView, Snapshot, Task } from "@contract";

import { App } from "./App";
import {
  addProject,
  checkAgent,
  checkAgents,
  firstStart,
  onNotificationsChanged,
  onStoreChanged,
  settings,
  snapshot,
  submitText,
} from "./ipc";

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return {
    ...original,
    addProject: vi.fn(),
    checkAgent: vi.fn(),
    checkAgents: vi.fn(),
    firstStart: vi.fn(),
    checkNotifications: vi.fn(() => Promise.resolve()),
    onNotificationsChanged: vi.fn(),
    onStoreChanged: vi.fn(),
    settings: vi.fn(),
    snapshot: vi.fn(),
    submitText: vi.fn(),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "style.css"), "utf8");

const project: Project = {
  id: "project-1",
  name: "harbor",
  repoPath: "/repo",
  care: "default",
  workerLocation: "local",
finishMode: "land", shareCards: false,
  crewAgent: "devin",
  createdAtMs: 0,
};

const empty: Snapshot = {
  lastSeq: 1,
  projects: [],
  tasks: [],
  taskKeys: [],
  openCards: [],
  activity: [],
  exchange: null,
};

const withProject: Snapshot = { ...empty, projects: [project] };

const withMessage: Snapshot = {
  ...withProject,
  exchange: { messageId: "m", projectId: "project-1", text: "Fix it", sentAtMs: 0, handledAtMs: null, reply: null },
};

const task: Task = {
  id: "task-1",
  projectId: "project-1",
  title: "Fix it",
  brief: "",
  state: "running",
  number: 1,
  createdAtMs: 0,
  updatedAtMs: 0,
};

const settingsView: SettingsView = {
  anthropicKey: null,
  projects: [],
  rememberedCommands: [],
  projectChecks: [],
  secondTargets: [],
  ticketSettings: [],
  sharedCards: [],
  crewModels: [],
  notifyCards: true,
  stayAwake: true,
  notificationProblem: null,
  letComputersIn: false,
  insideWsl: false,
};

function claude(status: AgentStatus, more: Partial<AgentStatusView> = {}): AgentStatusView {
  return { agent: "claude", status, detail: null, models: [], ...more };
}

function devin(status: AgentStatus, more: Partial<AgentStatusView> = {}): AgentStatusView {
  return { agent: "devin", status, detail: null, models: [], ...more };
}

let root: Root | null = null;
let storeChanged: () => void = () => {};

async function flush() {
  await act(async () => {
    for (let turn = 0; turn < 20; turn += 1) {
      await Promise.resolve();
    }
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

async function restart(): Promise<HTMLElement> {
  act(() => root?.unmount());
  document.body.innerHTML = "";
  return renderApp();
}

async function showSnapshot(next: Snapshot) {
  vi.mocked(snapshot).mockResolvedValue(next);
  await act(async () => storeChanged());
  await flush();
}

async function click(element: Element | null | undefined) {
  expect(element).toBeTruthy();
  await act(async () => {
    element?.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
  });
  await flush();
}

function button(container: HTMLElement, text: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll("button")].find((candidate) => candidate.textContent === text);
}

function steps(container: HTMLElement): (string | undefined)[][] {
  return [...container.querySelectorAll(".first-step")].map((step) => [
    step.querySelector("h2")?.textContent,
    step.querySelector('[role="status"]')?.textContent,
  ]);
}

function activeSection(container: HTMLElement): string | null | undefined {
  return container.querySelector(".settings-nav-item.active")?.textContent;
}

beforeEach(() => {
  vi.mocked(firstStart).mockResolvedValue(true);
  vi.mocked(snapshot).mockResolvedValue(empty);
  vi.mocked(checkAgent).mockResolvedValue(devin("signedIn"));
  vi.mocked(checkAgents).mockResolvedValue([]);
  vi.mocked(onNotificationsChanged).mockResolvedValue(() => {});
  vi.mocked(onStoreChanged).mockImplementation((handler) => {
    storeChanged = () => handler({ lastSeq: 1 });
    return Promise.resolve(() => {});
  });
  vi.mocked(settings).mockResolvedValue(settingsView);
  vi.mocked(addProject).mockResolvedValue({ ...settingsView, projects: [project] });
  vi.mocked(submitText).mockResolvedValue({} as Awaited<ReturnType<typeof submitText>>);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("the first start", () => {
  it("says what crewdeck is and lists the three steps with their state in words", async () => {
    const container = await renderApp();
    const panel = container.querySelector(".first-start");
    expect(panel?.querySelector("h1")?.textContent).toBe("Welcome to crewdeck");
    expect(panel?.querySelector(".first-start-intro")?.textContent).toContain("crew of coding agents");
    expect(steps(container)).toEqual([
      ["Sign in to Devin", "Done"],
      ["Add a project", "To do"],
      ["Give the first task", "To do"],
    ]);
    expect(document.activeElement).toBe(panel?.querySelector("h1"));
    const style = document.createElement("style");
    style.textContent = css;
    document.body.append(style);
    expect(container.querySelector(".input")).toBeNull();
    expect(getComputedStyle(container.querySelector(".add-project")!).display).toBe("none");
    expect(checkAgent).toHaveBeenCalledExactlyOnceWith("devin");
    expect(checkAgents).not.toHaveBeenCalled();
  });

  it("goes from the project step to Settings and back, and on to the message box", async () => {
    const container = await renderApp();
    await click(button(container, "Add a project"));
    expect(activeSection(container)).toBe("Projects");

    vi.mocked(snapshot).mockResolvedValue(withProject);
    const path = container.querySelector<HTMLInputElement>(".project-path");
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(path, "/repo");
      path?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(button(container, "Add"));

    expect(addProject).toHaveBeenCalledWith({ path: "/repo" });
    expect(container.querySelector(".settings-page")).toBeNull();
    expect(steps(container)[1]).toEqual(["Add a project", "Done"]);
    await click(button(container, "Write a task"));
    const field = container.querySelector<HTMLTextAreaElement>(".input textarea");
    expect(document.activeElement).toBe(field);
    expect(container.querySelector(".input .message-project")?.textContent).toContain("harbor");
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(field, "Fix the build");
      field?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(container.querySelector('.input button[aria-label="Send"]'));
    expect(submitText).toHaveBeenCalledWith({ projectId: "project-1", text: "Fix the build" });
  });

  it("stays in Settings when the folder cannot be added", async () => {
    vi.mocked(addProject).mockRejectedValue(new Error("not a git repository"));
    const container = await renderApp();
    await click(button(container, "Add a project"));
    const path = container.querySelector<HTMLInputElement>(".project-path");
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(path, "/tmp");
      path?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(button(container, "Add"));
    expect(activeSection(container)).toBe("Projects");
    expect(container.querySelector(".settings-error")?.textContent).toBe("not a git repository");
  });

  it.each([
    [devin("needsSignIn", { signInCommand: "devin auth login" }), "Not signed in", "devin auth login"],
    [devin("notInstalled", { installCommand: "get devin" }), "Not installed", "get devin"],
    [devin("checkFailed", { detail: "the check timed out" }), "Couldn't check", undefined],
    [devin("unknown", { detail: "Unknown" }), "Unknown", undefined],
  ])("shows an agent that is not ready as it is, without blocking step 2: %j", async (status, label, command) => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    vi.mocked(checkAgent).mockResolvedValue(status);
    const container = await renderApp();
    expect(steps(container)[0]).toEqual(["Sign in to Devin", label]);
    expect(container.querySelector(".command-pill")?.textContent).toBe(command);
    if (command) {
      await click(button(container, "Copy"));
      expect(writeText).toHaveBeenCalledWith(command);
    } else {
      expect(container.querySelector(".first-step")?.textContent).toContain("You can go on with the next steps.");
    }
    expect(button(container, "Add a project")?.disabled).toBe(false);

    vi.mocked(checkAgent).mockResolvedValue(devin("signedIn"));
    await click(button(container, "Check again"));
    expect(steps(container)[0]).toEqual(["Sign in to Devin", "Done"]);
  });

  it("follows the assistant chosen in Settings and never asks for Devin then", async () => {
    vi.mocked(settings).mockResolvedValue({ ...settingsView, assistantAgent: "claude" });
    vi.mocked(checkAgent).mockResolvedValue(claude("needsSignIn", { signInCommand: "claude auth login" }));
    const container = await renderApp();
    expect(checkAgent).toHaveBeenCalledExactlyOnceWith("claude");
    expect(steps(container)[0]).toEqual(["Sign in to Claude", "Needs sign-in"]);
    expect(container.querySelector(".command-pill")?.textContent).toBe("claude auth login");
    expect(container.querySelector(".first-step")?.textContent).toContain(
      "The assistant and new projects use Claude. To use Devin instead, choose it in Agent settings.",
    );

    vi.mocked(checkAgent).mockResolvedValue(claude("signedIn"));
    await click(button(container, "Check again"));
    expect(steps(container)[0]).toEqual(["Sign in to Claude", "Done"]);
    expect(container.querySelector(".first-start")?.textContent).not.toContain("Devin");
  });

  it("changes to the agent that the check settled on", async () => {
    vi.mocked(checkAgent).mockImplementation((agent) => {
      vi.mocked(settings).mockResolvedValue({ ...settingsView, assistantAgent: "claude" });
      return Promise.resolve(agent === "devin" ? devin("notInstalled") : claude("signedIn"));
    });
    const container = await renderApp();
    expect(vi.mocked(checkAgent).mock.calls).toEqual([["devin"], ["claude"]]);
    expect(steps(container)[0]).toEqual(["Sign in to Claude", "Done"]);
  });

  it("follows a change made in Settings after coming back", async () => {
    const container = await renderApp();
    await click(container.querySelector('button[aria-label="Settings"]'));
    vi.mocked(settings).mockResolvedValue({ ...settingsView, assistantAgent: "claude" });
    vi.mocked(checkAgent).mockResolvedValue(claude("signedIn"));
    await click(container.querySelector('button[aria-label="Back"]'));
    expect(steps(container)[0]).toEqual(["Sign in to Claude", "Done"]);
  });

  it("says plainly when it cannot tell", async () => {
    vi.mocked(checkAgent).mockResolvedValue(devin("unknown", { detail: "Unknown - open a session to check" }));
    const container = await renderApp();
    expect(container.querySelector(".first-step")?.textContent).toContain(
      "crewdeck cannot tell whether Devin is signed in.",
    );
  });

  it("does not call the agent signed in while the check runs or when it cannot run", async () => {
    let fail: (cause: Error) => void = () => {};
    vi.mocked(checkAgent).mockReturnValue(new Promise((_, reject) => (fail = reject)));
    const container = await renderApp();
    expect(steps(container)[0][1]).toBe("Checking...");
    await click(button(container, "Check again"));
    expect(checkAgent).toHaveBeenCalledTimes(1);
    await act(async () => fail(new Error("no answer")));
    await flush();
    expect(steps(container)[0][1]).toBe("Couldn't check");
    expect(container.querySelector(".first-step")?.textContent).toContain("no answer");
  });

  it("opens Agents from step 1 and General from the gear", async () => {
    vi.mocked(checkAgent).mockResolvedValue(devin("unknown"));
    const container = await renderApp();
    await click(button(container, "Agent settings"));
    expect(activeSection(container)).toBe("Agents");
    await click(container.querySelector('button[aria-label="Back"]'));
    await click(container.querySelector('button[aria-label="Settings"]'));
    expect(activeSection(container)).toBe("General");
  });

  it.each([
    ["a message", withMessage],
    ["a task", { ...withProject, tasks: [task] }],
  ])("ends with %s and does not come back when the project is removed", async (_, given) => {
    vi.mocked(snapshot).mockResolvedValue(withProject);
    const container = await renderApp();
    expect(steps(container)).toHaveLength(3);
    await showSnapshot(given);
    expect(steps(container)).toHaveLength(0);
    await showSnapshot(empty);
    expect(steps(container)).toHaveLength(0);

    vi.mocked(firstStart).mockResolvedValue(false);
    expect(steps(await restart())).toHaveLength(0);
  });

  it("never shows for data that is already in use, or when that cannot be read", async () => {
    vi.mocked(firstStart).mockResolvedValue(false);
    vi.mocked(snapshot).mockResolvedValue(withProject);
    expect(steps(await renderApp())).toHaveLength(0);
    vi.mocked(firstStart).mockRejectedValue(new Error("busy"));
    expect(steps(await restart())).toHaveLength(0);
    expect(checkAgent).not.toHaveBeenCalled();
  });

  it("makes way for the task board and returns after it", async () => {
    const container = await renderApp();
    await click(container.querySelector('button[aria-label="Task board"]'));
    expect(steps(container)).toHaveLength(0);
    await click(container.querySelector('button[aria-label="Task board"]'));
    expect(steps(container)).toHaveLength(3);
  });
});
