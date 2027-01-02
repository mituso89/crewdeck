// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Card, CoreCommand, MessageTo, OtherComputer, Project, SettingsView, Snapshot, TaskSummary, WaitingMessage } from "@contract";

import { App } from "./App";

const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  handlers: new Map<string, Set<(event: { payload: unknown }) => void>>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: tauri.invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, handler: (event: { payload: unknown }) => void) => {
    const handlers = tauri.handlers.get(name) ?? new Set();
    tauri.handlers.set(name, handlers.add(handler));
    return Promise.resolve(() => handlers.delete(handler));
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
let here: Snapshot;
let pictures: () => unknown;
let sent: { computerId: string | null; command: CoreCommand }[];
let settingsThere: SettingsView;
let messages: MessageTo[];
let waiting: WaitingMessage[];
let sending: () => Promise<unknown>;
let placing: () => Promise<unknown>;

function answer(command: CoreCommand): unknown {
  switch (command.kind) {
    case "snapshot":
      return { kind: "snapshot", value: here };
    case "submitText":
      return { kind: "message", value: {} };
    case "answerCard":
      return { kind: "card", value: farCard };
    case "pictureSupport":
      return pictures();
    case "conversation":
      return { kind: "conversation", value: { messages: [], cards: [] } };
    case "leavingProject":
      return { kind: "leavingProject", value: { openTasks: 0, hooks: 0, schedules: 0 } };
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
  return { kind: "settings", value: isThere ? settingsThere : { ...farSettings, projects: here.projects } };
}

async function flush() {
  for (let turn = 0; turn < 6; turn += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

function emit(name: string, payload: unknown) {
  tauri.handlers.get(name)?.forEach((handler) => handler({ payload }));
}

async function show(next: OtherComputer[]) {
  others = next;
  await act(async () => emit("other-computers-changed", null));
  await flush();
}

const mini = (extra: Partial<OtherComputer> = {}): OtherComputer => ({
  id: "mini-id",
  name: "mac-mini",
  reachable: true,
  takenOver: false,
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
  messages = [];
  waiting = [];
  sending = async () => (others[0].reachable ? "arrived" : "waits");
  placing = async () => ({ kind: "changed", project: project("moved", "harbor") });
  others = [mini()];
  settingsThere = farSettings;
  here = local;
  pictures = () => ({ kind: "pictureSupport", value: { type: "accepted" } });
  tauri.invoke.mockImplementation(async (name: string, args: { command: CoreCommand; computerId?: string; input: MessageTo }) => {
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
      case "waiting_messages":
        return waiting;
      case "send_to_computer":
        messages.push(args.input);
        return sending();
      case "change_computer":
      case "add_project_on":
        return placing();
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

const field = () => container.querySelector<HTMLTextAreaElement>(".input textarea")!;

async function type(into: HTMLInputElement | HTMLTextAreaElement, text: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(into), "value")?.set?.call(into, text);
    into.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function write(text: string) {
  await type(field(), text);
  await pressEnter();
}

async function pressEnter() {
  await act(async () => {
    field().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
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

async function click(name: string) {
  const found = [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (entry) => entry.getAttribute("aria-label") === name || entry.textContent === name,
  );
  await act(async () => found!.click());
  await flush();
}

async function showHere(next: Snapshot) {
  here = next;
  await act(async () => emit("store-changed", { lastSeq: 2 }));
  await flush();
}

function late() {
  let end: { resolve: (value: unknown) => void; reject: (cause: unknown) => void };
  const answer = new Promise((resolve, reject) => {
    end = { resolve, reject };
  });
  const settle = async (by: () => void) => {
    await act(async () => by());
    await flush();
  };
  return {
    answer: () => answer,
    resolve: (value: unknown) => settle(() => end.resolve(value)),
    reject: (message: string) => settle(() => end.reject({ message })),
  };
}

async function leaveSettings() {
  await act(async () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
  await flush();
}

async function pickProject(name: string) {
  await click("Project for this message");
  const option = [...container.querySelectorAll<HTMLElement>('.input [role="option"]')].find(
    (entry) => entry.textContent === name,
  );
  await act(async () => option!.click());
}

async function select(label: string, value: string) {
  const list = container.querySelector<HTMLSelectElement>(`select[aria-label="${label}"]`)!;
  await act(async () => {
    list.value = value;
    list.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

async function moveHarborToMacMini() {
  await click("Settings");
  await click("Projects");
  await click("Change the computer of harbor");
  await type(container.querySelector<HTMLInputElement>('form[aria-label="Change the computer of harbor"] .project-path')!, "/srv/harbor");
  await click("Change computer");
  await leaveSettings();
}

const goesTo = () => container.querySelector("#message-project")?.textContent;
const receipt = () => container.querySelector(".receipt")?.textContent;
const spoken = () => container.querySelector('.input [role="status"]')?.textContent;
const withoutHarbor: Snapshot = { ...empty, projects: [project("alpha", "alpha")] };
const withHarbor: Snapshot = { ...empty, projects: [project("here", "harbor"), project("alpha", "alpha")] };
const moved = mini({ snapshot: { ...empty, projects: [project("moved", "harbor")] } });

const notice = "harbor now runs on mac-mini.";
const waitsForHarbor = "Goes to project harbor (mac-mini), waiting for it to appear";
const changedToMoved = { kind: "changed", project: project("moved", "harbor") };

describe("a project that moved to another computer", () => {
  beforeEach(async () => {
    await show([mini({ snapshot: empty })]);
    await showHere(withHarbor);
  });

  it("is named while it is in no list yet and stays the target of what is typed then", async () => {
    await moveHarborToMacMini();
    expect(goesTo()).toBe(waitsForHarbor);
    await showHere(withoutHarbor);
    await type(field(), "Fix it");
    expect(goesTo()).toBe(waitsForHarbor);
    expect([receipt(), spoken()]).toEqual([notice, notice]);
    await show([moved]);
    expect(goesTo()).toBe("Goes to project harbor (mac-mini)");
    await show([mini({ snapshot: empty })]);
    expect(goesTo()).toBe("Goes to project alpha");
  });

  it.each([true, false])("gets a message on its computer before it is in a list, in reach: %s", async (reachable) => {
    await moveHarborToMacMini();
    await showHere(withoutHarbor);
    await show([mini({ snapshot: empty, reachable })]);
    await write("Fix it");
    expect(messages).toEqual([{ computerId: "mini-id", message: { projectId: "moved", text: "Fix it" } }]);
    expect(sent.some((entry) => entry.command.kind === "submitText")).toBe(false);
    expect(field().value).toBe("");
  });

  it("takes a message along that was being written for it and says so", async () => {
    await type(field(), "For harbor");
    await moveHarborToMacMini();
    await showHere(withoutHarbor);
    expect(receipt()).toBe(`${notice} The message you are writing goes there too.`);
    expect(goesTo()).toBe(waitsForHarbor);
    await show([moved]);
    expect(goesTo()).toBe("Goes to project harbor (mac-mini)");
    expect(field().value).toBe("For harbor");
  });

  it.each(["before", "after"])("takes along a message begun during the change when the old one goes %s the end", async (order) => {
    const change = late();
    placing = change.answer;
    await moveHarborToMacMini();
    await type(field(), "For harbor");
    if (order === "before") {
      await showHere(withoutHarbor);
      expect(receipt()).toBe("harbor was removed. Messages now go to alpha.");
    }
    await change.resolve(changedToMoved);
    await showHere(withoutHarbor);
    expect(goesTo()).toBe(waitsForHarbor);
    expect(receipt()).toBe(`${notice} The message you are writing goes there too.`);
  });

  it("leaves a message for another project where it is, also when it was begun during the change", async () => {
    const change = late();
    placing = change.answer;
    await moveHarborToMacMini();
    await pickProject("alpha");
    await type(field(), "For alpha");
    await change.resolve(changedToMoved);
    await showHere(withoutHarbor);
    await show([moved]);
    expect(receipt()).toBe(notice);
    expect(goesTo()).toBe("Goes to project alpha");
  });

  it("takes along the message for the only project, and a project added later does not get it", async () => {
    await showHere({ ...empty, projects: [project("here", "harbor")] });
    const change = late();
    placing = change.answer;
    await moveHarborToMacMini();
    await type(field(), "For harbor");
    await showHere(empty);
    await change.resolve(changedToMoved);
    expect(goesTo()).toBe(waitsForHarbor);
    expect(receipt()).toBe(`${notice} The message you are writing goes there too.`);
    await showHere(withoutHarbor);
    await show([moved]);
    expect(goesTo()).toBe("Goes to project harbor (mac-mini)");
    expect(field().value).toBe("For harbor");
    await pressEnter();
    expect(messages).toEqual([{ computerId: "mini-id", message: { projectId: "moved", text: "For harbor" } }]);
  });

  it("says where a message goes when its only project was removed and another one is added", async () => {
    await showHere({ ...empty, projects: [project("here", "harbor")] });
    await type(field(), "For harbor");
    await showHere(empty);
    await showHere(withoutHarbor);
    expect(goesTo()).toBe("Goes to project alpha");
    expect(receipt()).toBe("harbor was removed. Messages now go to alpha.");
  });

  it.each(["with the answer", "before the answer"])("says both when a draft of a removed project goes to one that is added on another computer and appears %s", async (order) => {
    await showHere({ ...empty, projects: [project("here", "harbor")] });
    await type(field(), "For harbor");
    await showHere(empty);
    const adding = late();
    placing = adding.answer;
    await click("Add a project to start");
    await select("Runs on", "mini-id");
    await type(container.querySelector<HTMLInputElement>('input[aria-label="Project path"]')!, "/srv/alpha");
    await click("Add");
    const alpha = project("far-alpha", "alpha");
    if (order === "before the answer") {
      await show([mini({ snapshot: { ...empty, projects: [alpha] } })]);
    }
    await adding.resolve(alpha);
    const both = "harbor was removed. Messages now go to alpha (mac-mini). alpha was added. It runs on mac-mini.";
    expect([receipt(), spoken()]).toEqual([both, both]);
    expect(goesTo()).toContain("Goes to project alpha (mac-mini)");
    expect(field().value).toBe("For harbor");
  });

  it("says that the shown project was removed when the new one is on a computer that is gone", async () => {
    const change = late();
    placing = change.answer;
    await moveHarborToMacMini();
    await show([]);
    await change.resolve(changedToMoved);
    expect(goesTo()).toBe("Goes to project harbor");
    await showHere(withoutHarbor);
    const removed = "harbor was removed. Messages now go to alpha.";
    expect([receipt(), spoken()]).toEqual([removed, removed]);
    await showHere({ ...empty, projects: [project("first", "first"), project("alpha", "alpha")] });
    expect(goesTo()).toBe("Goes to project alpha");
  });

  it("says that the change failed after Settings was closed", async () => {
    const change = late();
    placing = change.answer;
    await moveHarborToMacMini();
    await change.reject("The connection was lost.");
    expect(container.querySelector(".receipt.error")?.textContent).toBe(
      "There was a problem while changing the computer of harbor to mac-mini: The connection was lost.",
    );
  });
});

describe("the result in Settings", () => {
  const shown = vi.fn();

  beforeEach(async () => {
    shown.mockReset();
    Element.prototype.scrollIntoView = function (this: Element) {
      shown(this.textContent);
    };
    await show([mini({ snapshot: empty })]);
    await showHere(withHarbor);
    await click("Settings");
    await click("Projects");
  });

  afterEach(() => {
    Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  });

  const changeComputer = async () => {
    await click("Change the computer of harbor");
    await type(container.querySelector<HTMLInputElement>('form[aria-label="Change the computer of harbor"] .project-path')!, "/srv/harbor");
    await click("Change computer");
  };

  it("is brought into view each time, also when it says the same again", async () => {
    await changeComputer();
    expect(shown.mock.calls).toEqual([[notice]]);
    await changeComputer();
    expect(shown.mock.calls).toEqual([[notice], [notice]]);
  });

  it("is shown while a search is open, also when the project left the results", async () => {
    await type(container.querySelector<HTMLInputElement>('input[aria-label="Find a setting"]')!, "harbor");
    here = withoutHarbor;
    await changeComputer();
    expect(container.querySelector(".settings-empty")).not.toBeNull();
    expect(container.querySelector('.settings-content [role="status"]')?.textContent).toBe(notice);
    expect(shown).toHaveBeenCalledWith(notice);
  });
});

describe("a clone that ends after Settings was closed", () => {
  let clone: ReturnType<typeof late>;

  beforeEach(async () => {
    await show([mini({ snapshot: empty })]);
    await showHere(empty);
    clone = late();
    placing = clone.answer;
    await click("Add a project to start");
    await select("Runs on", "mini-id");
    await select("Where the files come from", "clone");
    await type(container.querySelector<HTMLInputElement>('input[aria-label="Repository address"]')!, "work:harbor");
    await click("Add");
    await leaveSettings();
  });

  it("leaves Settings open that were opened again", async () => {
    await click("Add a project to start");
    await clone.resolve(project("moved", "harbor"));
    expect(container.querySelector(".settings-page")).not.toBeNull();
    await leaveSettings();
    expect(receipt()).toBe("harbor was added. It runs on mac-mini.");
    expect(goesTo()).toBe(waitsForHarbor);
  });

  it("says that it failed", async () => {
    await clone.reject("Permission denied (publickey).");
    expect(container.querySelector(".receipt.error")?.textContent).toBe(
      "There was a problem while adding a project on mac-mini: Permission denied (publickey).",
    );
  });
});

describe("a message that is still being sent", () => {
  it("is sent once and leaves alone what was typed meanwhile", async () => {
    const slow = late();
    sending = slow.answer;
    await pickTheFarProject();
    await write("Fix it");
    await pressEnter();
    expect(messages).toHaveLength(1);
    expect(receipt()).toBe("Sending to mac-mini...");
    expect(container.querySelector(".send")?.getAttribute("aria-busy")).toBe("true");

    await write("Then test it");
    expect(messages).toHaveLength(1);
    expect(receipt()).toContain("Not sent yet");
    await slow.resolve("arrived");
    expect(field().value).toBe("Then test it");
    expect(receipt()).not.toContain("Not sent yet");
    expect(container.querySelector(".send")?.getAttribute("aria-busy")).toBe("false");
    await pressEnter();
    expect(messages.map(({ message }) => message.text)).toEqual(["Fix it", "Then test it"]);
    expect(field().value).toBe("");
  });
});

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
    expect(messages).toEqual([{ computerId: "mini-id", message: { projectId: "there", text: "Fix it" } }]);
    expect(sent.some((entry) => entry.command.kind === "submitText")).toBe(false);
  });

  it("shows the last view read-only and lets a message wait while it is out of reach", async () => {
    await pickTheFarProject();
    await show([mini({ reachable: false })]);
    expect(container.querySelector(".out-of-reach")?.textContent).toContain("mac-mini is out of reach");
    expect(button("Blue")?.disabled).toBe(true);
    await write("Fix it");
    expect(messages).toEqual([{ computerId: "mini-id", message: { projectId: "there", text: "Fix it" } }]);
    expect(container.querySelector<HTMLTextAreaElement>(".input textarea")!.value).toBe("");
    expect(container.textContent).toContain("Your message waits here. It is sent as soon as mac-mini can take it.");
    expect(sentThere("answerCard")).toHaveLength(0);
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
    expect(messages).toEqual([]);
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

describe("a window that closes right after an answer", () => {
  const oneFrameMs = 20;

  it("leaves no timer behind that changes it later", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      await act(async () => button("Red")!.click());
      expect(sentThere("answerCard")).toHaveLength(1);
      vi.advanceTimersByTime(oneFrameMs);
      expect(vi.getTimerCount()).toBe(1);
      act(() => root.unmount());
      vi.advanceTimersByTime(oneFrameMs);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });
});
