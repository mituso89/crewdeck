// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Card, CoreCommand, OtherComputer, Project, SettingsView, Snapshot, TaskSummary } from "@contract";

import { App } from "./App";

const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  handlers: new Map<string, (event: { payload: unknown }) => void>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: tauri.invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, handler: (event: { payload: unknown }) => void) => {
    tauri.handlers.set(name, handler);
    return Promise.resolve(() => tauri.handlers.delete(name));
  },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function project(id: string, name: string): Project {
  return { id, name, repoPath: `/repos/${name}`, care: "default", workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "devin", createdAtMs: 0 };
}

function task(id: string, projectId: string): TaskSummary {
  return { id, projectId, title: `Title of ${id}`, state: "running", createdAtMs: 1, updatedAtMs: 1 } as TaskSummary;
}

const farCard = {
  id: "far-card",
  taskId: "far-task",
  title: "Which color?",
  bodyHtml: "<p>pick</p>",
  shape: { kind: "decision", options: [{ id: "red", label: "Red", recommended: false }, { id: "blue", label: "Blue", recommended: false }] },
  purpose: "decision",
  createdAtMs: 1,
} as Card;

const empty: Snapshot = { lastSeq: 1, projects: [], tasks: [], taskKeys: [], openCards: [], activity: [], exchange: null };
const local: Snapshot = { ...empty, projects: [project("here", "harbor")] };
const far: Snapshot = {
  ...empty,
  projects: [project("there", "harbor")],
  tasks: [task("far-task", "there")],
  taskKeys: [{ taskId: "far-task", key: "HA-1" }],
  openCards: [farCard],
};

const farSettings: SettingsView = {
  anthropicKey: null,
  assistantAgent: "devin",
  reviewerAgent: null,
  projects: far.projects,
  rememberedCommands: [],
  projectChecks: [],
  secondTargets: [],
  ticketSettings: [],
  sharedCards: [],
  crewModels: [],
  notifyCards: true,
  stayAwake: true,
  notificationProblem: null,
  letComputersIn: true,
  insideWsl: false,
};

let root: Root;
let container: HTMLElement;
let others: OtherComputer[];
let pictures: () => unknown;
let sent: { computerId: string | null; command: CoreCommand }[];
let settingsThere: SettingsView;

function answer(command: CoreCommand): unknown {
  switch (command.kind) {
    case "snapshot":
      return { kind: "snapshot", value: local };
    case "submitText":
      return { kind: "message", value: {} };
    case "answerCard":
      return { kind: "card", value: farCard };
    case "pictureSupport":
      return pictures();
    case "conversation":
      return { kind: "conversation", value: { messages: [], cards: [] } };
    default:
      throw new Error(`not expected: ${command.kind}`);
  }
}

function answerSettings(command: CoreCommand, isThere: boolean): unknown {
  switch (command.kind) {
    case "setTicketSettings": {
      const { projectId, sendComments } = command.input;
      const saved = { projectId, organization: "dev.azure.com/example", azureProject: "Shop", sendComments };
      settingsThere = isThere ? { ...settingsThere, ticketSettings: [saved] } : settingsThere;
      break;
    }
    case "removeTicketSettings":
      settingsThere = isThere ? { ...settingsThere, ticketSettings: [] } : settingsThere;
      break;
    case "settings":
      break;
    case "codeHosts":
      return {
        kind: "codeHosts",
        value: isThere
          ? [{ id: "h1", kind: "azureDevOps", address: "dev.azure.com/example", token: { kind: "saved", updatedAtMs: 1 } }]
          : [],
      };
    case "checkAgents":
      return { kind: "agentStatuses", value: [] };
    case "directions":
    case "hooks":
    case "serviceKeys":
      return { kind: command.kind, value: [] };
    default:
      return answer(command);
  }
  return { kind: "settings", value: isThere ? settingsThere : { ...farSettings, projects: local.projects } };
}

async function flush() {
  for (let turn = 0; turn < 6; turn += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function show(next: OtherComputer[]) {
  others = next;
  await act(async () => tauri.handlers.get("other-computers-changed")?.({ payload: null }));
  await flush();
}

const mini = (extra: Partial<OtherComputer> = {}): OtherComputer => ({
  id: "mini-id",
  name: "mac-mini",
  reachable: true,
  seenAtMs: Date.now(),
  snapshot: far,
  ...extra,
});

const button = (text: string) =>
  [...container.querySelectorAll("button")].find((entry) => entry.textContent?.includes(text));
const sentThere = (kind: string) => sent.filter((entry) => entry.computerId === "mini-id" && entry.command.kind === kind);

beforeEach(async () => {
  window.localStorage.clear();
  sent = [];
  others = [mini()];
  settingsThere = farSettings;
  pictures = () => ({ kind: "pictureSupport", value: { type: "accepted" } });
  tauri.invoke.mockImplementation(async (name: string, args: { command: CoreCommand; computerId?: string }) => {
    switch (name) {
      case "request":
      case "request_on_computer":
        sent.push({ computerId: args.computerId ?? null, command: args.command });
        return answerSettings(args.command, args.computerId === "mini-id");
      case "other_computers":
        return others;
      case "computers":
      case "other_conversations":
        return [];
      default:
        return null;
    }
  });
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root.render(<App />));
  await flush();
});

afterEach(() => {
  act(() => root.unmount());
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

async function write(text: string) {
  const field = container.querySelector<HTMLTextAreaElement>(".input textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(field, text);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => {
    field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
  await flush();
}

async function attachPicture() {
  const bytes = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const event = new Event("paste", { bubbles: true, cancelable: true });
  const clipboardData = { types: ["Files"], files: [new File([bytes], "shot.png")], getData: () => "" };
  await act(async () => {
    container.querySelector(".input textarea")!.dispatchEvent(Object.assign(event, { clipboardData }));
  });
  await flush();
}

async function pickTheFarProject() {
  await act(async () => container.querySelector<HTMLButtonElement>(".input button.choice")!.click());
  const option = [...container.querySelectorAll<HTMLElement>('.input [role="option"]')].find(
    (entry) => entry.textContent === "harbor (mac-mini)",
  );
  await act(async () => option!.click());
}

describe("cards and messages of another computer", () => {
  it("shows its card with its name and answers it there", async () => {
    expect(container.querySelector(".on-computer")?.textContent).toBe("on mac-mini");
    await act(async () => button("Blue")!.click());
    await flush();
    await vi.waitFor(() => expect(sentThere("answerCard")).toHaveLength(1));
    expect(sentThere("answerCard")[0].command).toMatchObject({ input: { cardId: "far-card", optionId: "blue" } });
    expect(sent.some((entry) => entry.computerId === null && entry.command.kind === "answerCard")).toBe(false);
  });

  it("sends a message to the computer that has the project", async () => {
    await pickTheFarProject();
    await write("Fix it");
    expect(sentThere("submitText")[0].command).toMatchObject({ input: { projectId: "there", text: "Fix it" } });
  });

  it("shows the last view read-only and keeps the text of a message while it is out of reach", async () => {
    await pickTheFarProject();
    await show([mini({ reachable: false })]);
    expect(container.querySelector(".out-of-reach")?.textContent).toContain("mac-mini is out of reach");
    expect(button("Blue")?.disabled).toBe(true);
    await write("Fix it");
    expect(sentThere("submitText")).toHaveLength(0);
    expect(container.querySelector<HTMLTextAreaElement>(".input textarea")!.value).toBe("Fix it");
    expect(container.textContent).toContain("so your message was not sent");
  });

  it("asks again whether a picture is accepted when the computer is back", async () => {
    await pickTheFarProject();
    await show([mini({ reachable: false })]);
    pictures = () => {
      throw { message: "mac-mini is out of reach, so this cannot be done there now." };
    };
    await attachPicture();
    await vi.waitFor(() => expect(container.textContent).toContain("so this cannot be done there now"));

    pictures = () => ({ kind: "pictureSupport", value: { type: "refused", reason: "This agent takes no pictures." } });
    await show([mini()]);
    await vi.waitFor(() => expect(container.textContent).toContain("This agent takes no pictures."));
    expect(container.textContent).not.toContain("so this cannot be done there now");
    await write("Look at this");
    expect(sentThere("submitText")).toHaveLength(0);
  });

  it("takes its card away when the computer is removed", async () => {
    await show([]);
    expect(container.textContent).not.toContain("Which color?");
    expect(container.querySelector(".on-computer")).toBeNull();
  });
});

describe("settings of another computer", () => {
  const press = async (label: string) => {
    await act(async () => container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!.click());
    await flush();
  };
  const ticketAddress = () =>
    container.querySelector<HTMLInputElement>('input[aria-label="harbor Azure DevOps project"]');

  it("saves and removes the ticket settings of a project there and not here", async () => {
    await press("Settings");
    await act(async () => button("Projects")!.click());
    await flush();
    expect(ticketAddress()).toBeNull();

    const place = container.querySelector<HTMLSelectElement>('select[aria-label="Settings of"]')!;
    await act(async () => {
      place.value = "mini-id";
      place.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush();
    expect(ticketAddress()?.placeholder).toBe("dev.azure.com/example/my-project");
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(ticketAddress(), "dev.azure.com/example/Shop");
      ticketAddress()!.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await press("Save the Azure DevOps project of harbor");
    expect(sentThere("setTicketSettings").map((entry) => entry.command)).toEqual([
      {
        kind: "setTicketSettings",
        input: { projectId: "there", address: "dev.azure.com/example/Shop", sendComments: false },
      },
    ]);

    await press("Turn off the tickets of harbor");
    expect(sentThere("removeTicketSettings").map((entry) => entry.command)).toEqual([
      { kind: "removeTicketSettings", input: { projectId: "there" } },
    ]);
    expect(ticketAddress()?.value).toBe("");
    const sentHere = sent.filter((entry) => entry.computerId === null).map((entry) => entry.command.kind);
    expect(sentHere).not.toContain("setTicketSettings");
    expect(sentHere).not.toContain("removeTicketSettings");
  });
});
