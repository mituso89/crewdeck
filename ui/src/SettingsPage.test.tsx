// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AgentKind, AgentStatusView, AppSwitch, CodeHostView, NotificationProblem, Project, SetTicketSettings, SettingsView } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { SettingsPage } from "./SettingsPage";
import { knownModelNames, notificationProblemNotes, reviewerModelChoices, reviewHelp, stayAwakeInWslNote } from "./settingsState";
import { letComputersInCopy } from "./computers";
import { answering, asked } from "./testCore";

const refusal = "project p1 not found";

const project: Project = {
  id: "p1",
  name: "harbor",
  repoPath: "/repos/harbor",
  care: "default",
  workerLocation: "local", finishMode: "land", shareCards: false,
  reviewerModel: null,
  claudeBuilderModel: null,
  crewAgent: "devin",
  createdAtMs: 1,
};

const devin: AgentStatusView = {
  agent: "devin",
  status: "signedIn",
  detail: null,
  models: [
    { id: "swe-2", name: "SWE 2" },
    { id: "opus", name: "Opus" },
  ],
};

const claude: AgentStatusView = {
  agent: "claude",
  status: "signedIn",
  detail: null,
  models: [
    { id: "opus", name: "Opus" },
    { id: "sonnet", name: "Sonnet" },
  ],
};

let offered: AgentStatusView["models"];
let view: SettingsView;
let refuse: boolean;
let codeHostList: CodeHostView[];
let settleOnCheck: AgentKind | null;
let settingsReply: Promise<void> | null;
let sharingReply: Promise<void> | null;
let container: HTMLElement;
let root: Root;

function withProject(change: Partial<Project>): SettingsView {
  view = { ...view, projects: [{ ...view.projects[0], ...change }] };
  return view;
}

interface ProjectInput {
  agent?: AgentKind | null;
  care?: Project["care"];
  model?: string | null;
  workerLocation?: Project["workerLocation"];
  finishMode?: Project["finishMode"];
  switch?: AppSwitch;
  on?: boolean;
  projectId?: string;
  command?: string;
}

async function backend(command: string, input?: ProjectInput & { cardId?: string }) {
  switch (command) {
    case "setShareCards":
      if (refuse) {
        throw { message: refusal };
      }
      return withProject({ shareCards: input?.on });
    case "removeCardLink":
      if (refuse) {
        throw { message: "GitHub could not be reached" };
      }
      view = { ...view, sharedCards: view.sharedCards.filter((card) => card.cardId !== input?.cardId) };
      return view;
    case "cardSharing":
      await sharingReply;
      return null;
    case "settings": {
      const read = view;
      await settingsReply;
      return read;
    }
    case "codeHosts":
      return codeHostList;
    case "addProject":
      view = { ...view, assistantAgent: settleOnCheck ?? view.assistantAgent };
      throw { message: "not a git repository" };
    case "checkAgents":
      view = { ...view, assistantAgent: settleOnCheck ?? view.assistantAgent };
      return [{ ...devin, models: offered }, claude];
    case "setAssistantAgent":
      if (refuse) {
        throw { message: refusal };
      }
      view = { ...view, assistantAgent: input?.agent ?? null };
      return view;
    case "setReviewerAgent":
      view = { ...view, reviewerAgent: input?.agent ?? null };
      return view;
    case "setAppSwitch":
      if (refuse) {
        throw { message: refusal };
      }
      view = { ...view, [input?.switch ?? ""]: input?.on };
      return view;
    case "setProjectAgent":
      if (refuse) {
        throw { message: refusal };
      }
      return withProject({ crewAgent: input?.agent ?? undefined });
    case "setProjectCare":
      return withProject({ care: input?.care });
    case "setProjectReviewerModel":
      if (refuse) {
        throw { message: refusal };
      }
      return withProject({ reviewerModel: input?.model });
    case "setProjectBuilderModel":
      if (refuse) {
        throw { message: refusal };
      }
      return withProject({ claudeBuilderModel: input?.model });
    case "setProjectWorkerLocation":
      if (refuse) {
        throw { message: "project not found" };
      }
      return withProject({ workerLocation: input?.workerLocation });
    case "setProjectFinishMode":
      if (refuse) {
        throw { message: "project not found" };
      }
      return withProject({ finishMode: input?.finishMode });
    case "rememberCommand":
      if (refuse) {
        throw { message: refusal };
      }
      view = {
        ...view,
        rememberedCommands: [
          ...view.rememberedCommands,
          { projectId: input?.projectId ?? "", command: input?.command ?? "", createdAtMs: 1 },
        ],
      };
      return view;
    case "forgetCommand":
      view = {
        ...view,
        rememberedCommands: view.rememberedCommands.filter((entry) => entry.command !== input?.command),
      };
      return view;
    case "addProjectCheck":
      if (refuse) {
        throw { message: refusal };
      }
      view = {
        ...view,
        projectChecks: [
          ...view.projectChecks,
          { id: "c1", projectId: input?.projectId ?? "", command: input?.command ?? "", minutes: 30 },
        ],
      };
      return view;
    case "cleanCheckFolder":
      return true;
    case "setSecondTarget":
      if (refuse) {
        throw { message: refusal };
      }
      view = { ...view, secondTargets: [input as unknown as SettingsView["secondTargets"][number]] };
      return view;
    case "removeSecondTarget":
      view = { ...view, secondTargets: [] };
      return view;
    case "setTicketSettings": {
      if (refuse) {
        throw { message: refusal };
      }
      const { projectId, address, sendComments } = input as unknown as SetTicketSettings;
      const [host, organization, azureProject] = address.split("/");
      view = {
        ...view,
        ticketSettings: [{ projectId, organization: `${host}/${organization}`, azureProject, sendComments }],
      };
      return view;
    }
    case "removeTicketSettings":
      view = { ...view, ticketSettings: [] };
      return view;
    default:
      throw new Error(`unexpected command ${command}`);
  }
}

function select(label: string): HTMLSelectElement {
  const found = container.querySelector<HTMLSelectElement>(`select[aria-label="${label}"]`);
  if (!found) {
    throw new Error(`no select ${label}`);
  }
  return found;
}

async function choose(label: string, value: string) {
  await act(async () => {
    const control = select(label);
    control.value = value;
    control.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  view = {
    anthropicKey: null,
    assistantAgent: "devin",
    reviewerAgent: null,
    projects: [project],
    rememberedCommands: [],
    projectChecks: [],
    secondTargets: [],
    ticketSettings: [],
    sharedCards: [],
    crewModels: [
      { agent: "devin", model: "swe-2" },
      { agent: "claude", model: "opus" },
      { agent: "codex", model: null },
    ],
    notifyCards: true,
    stayAwake: true,
    notificationProblem: null,
    letComputersIn: false,
    insideWsl: false,
  };
  refuse = false;
  codeHostList = [];
  settleOnCheck = null;
  settingsReply = null;
  sharingReply = null;
  offered = devin.models;
  invokeMock.mockReset();
  invokeMock.mockImplementation(answering(backend));
  listenMock.mockReset();
  listenMock.mockResolvedValue(() => {});
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await openProjects();
});

async function openSection(name: string) {
  const section = [...container.querySelectorAll("button")].find((button) => button.textContent === name);
  await act(async () => section?.click());
}

async function openProjects() {
  await act(async () => root.render(<SettingsPage initialSection="general" onClose={() => {}} />));
  const projects = [...container.querySelectorAll("button")].find((button) => button.textContent === "Projects");
  await act(async () => projects?.click());
}

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

describe("general switches", () => {
  const toggle = (label: string) => {
    const found = container.querySelector<HTMLButtonElement>(`button[role="switch"][aria-label="${label}"]`);
    if (!found) {
      throw new Error(`no switch ${label}`);
    }
    return found;
  };

  async function openGeneral(change: Partial<SettingsView> = {}) {
    view = { ...view, ...change };
    await act(async () => root.unmount());
    root = createRoot(container);
    await act(async () => root.render(<SettingsPage initialSection="general" onClose={() => {}} />));
  }

  it.each([
    ["Card notifications", "notifyCards"],
    ["Stay awake while the crew works", "stayAwake"],
  ])("saves %s", async (label, name) => {
    await openGeneral();
    expect(toggle(label).getAttribute("aria-checked")).toBe("true");

    await act(async () => toggle(label).click());
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setAppSwitch", { switch: name, on: false }));
    expect(toggle(label).getAttribute("aria-checked")).toBe("false");

    await act(async () => toggle(label).click());
    expect(toggle(label).getAttribute("aria-checked")).toBe("true");
  });

  it("follows a change that was made outside the window", async () => {
    const label = "Let my other computers in";
    await openSection("Computers");
    view = { ...view, letComputersIn: true };
    await act(async () => {
      for (const [event, handler] of listenMock.mock.calls) {
        if (event === "store-changed") {
          handler({ payload: { lastSeq: 1 } });
        }
      }
    });
    expect(toggle(label).getAttribute("aria-checked")).toBe("true");
  });

  it("lets other computers in only after the switch is turned on", async () => {
    const label = "Let my other computers in";
    await openSection("Computers");
    expect(toggle(label).getAttribute("aria-checked")).toBe("false");
    expect(container.textContent).toContain(letComputersInCopy.sentence);
    await act(async () => toggle(label).click());
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setAppSwitch", { switch: "letComputersIn", on: true }));
    expect(toggle(label).getAttribute("aria-checked")).toBe("true");
  });

  it("keeps the saved value when a change is refused", async () => {
    await openGeneral();
    refuse = true;
    await act(async () => toggle("Card notifications").click());
    expect(container.querySelector(".settings-error")?.textContent).toBe(refusal);
    expect(toggle("Card notifications").getAttribute("aria-checked")).toBe("true");
  });

  it("says once that no notification service was reached, only while notifications are on", async () => {
    const notes = () => [...container.querySelectorAll(".settings-note")].map((note) => note.textContent);
    await openGeneral();
    expect(notes()).toEqual([]);

    await openGeneral({ notificationProblem: "noService" });
    expect(notes()).toEqual([notificationProblemNotes.noService]);

    await act(async () => toggle("Card notifications").click());
    expect(notes()).toEqual([]);
  });

  it("says why notifications cannot reach Windows and that WSL cannot keep it awake", async () => {
    const notes = () => [...container.querySelectorAll(".settings-note")].map((note) => note.textContent);
    await openGeneral({ notificationProblem: "interopOff", insideWsl: true });
    expect(notes()).toEqual([notificationProblemNotes.interopOff, stayAwakeInWslNote]);

    await act(async () => toggle("Stay awake while the crew works").click());
    expect(notes()).toEqual([notificationProblemNotes.interopOff]);
  });
});

describe("a change in the notification service", () => {
  const notes = () => [...container.querySelectorAll(".settings-note")].map((note) => note.textContent);

  async function announce(problem: NotificationProblem | null) {
    const [, handler] = listenMock.mock.calls.filter(([name]) => name === "notifications-changed").at(-1) ?? [];
    await act(async () => handler({ payload: { problem } }));
  }

  async function reopen() {
    await act(async () => root.unmount());
    root = createRoot(container);
    await act(async () => root.render(<SettingsPage initialSection="general" onClose={() => {}} />));
  }

  it("shows and clears the note on the open page", async () => {
    await reopen();
    expect(notes()).toEqual([]);
    await announce("noService");
    expect(notes()).toEqual([notificationProblemNotes.noService]);
    await announce(null);
    expect(notes()).toEqual([]);
  });

  it("is kept when it arrives before the settings", async () => {
    let answer: (settings: SettingsView) => void = () => {};
    invokeMock.mockImplementation(answering(() => new Promise<SettingsView>((resolve) => (answer = resolve))));
    await reopen();
    await announce("noService");
    await act(async () => answer(view));
    expect(notes()).toEqual([notificationProblemNotes.noService]);
  });

  it("still opens the settings when changes cannot be followed", async () => {
    listenMock.mockRejectedValue(new Error("no events"));
    await reopen();
    expect(container.querySelector(".settings-error")?.textContent).toBe("no events");
    expect(container.querySelectorAll('button[role="switch"]')).toHaveLength(2);
  });
});

describe("project review settings", () => {
  it("offers both care levels and every reviewer model except the crew model", () => {
    expect([...select("harbor care").options].map((option) => option.value)).toEqual(["default", "quick"]);
    expect([...select("harbor reviewer model").options].map((option) => option.textContent)).toEqual([
      "Automatic",
      "Opus",
    ]);
  });

  it("leaves out the model of the project's own crew agent", async () => {
    const offeredModels = () => [...select("harbor reviewer model").options].map((option) => option.textContent);

    await choose("harbor crew agent", "claude");
    expect(invokeMock).toHaveBeenCalledWith(...asked("setProjectAgent", { projectId: "p1", agent: "claude" }));
    expect(offeredModels()).toEqual(["Automatic", "SWE 2"]);

    await choose("harbor crew agent", "codex");
    expect(offeredModels()).toEqual(["Automatic", "SWE 2", "Opus"]);
  });

  it.each([
    ["only the crew model", [{ id: "swe-2", name: "SWE 2" }]],
    ["no models", []],
  ])("points to Quick care when Devin offers %s", async (_, models) => {
    await act(async () => root.unmount());
    root = createRoot(container);
    offered = models;
    await openProjects();

    const help = () => container.querySelector(".project-review-help")?.textContent;
    expect(select("harbor reviewer model").disabled).toBe(true);
    expect(help()).toContain("No other reviewer model is available. Set Care to Quick");

    await choose("harbor care", "quick");
    expect(help()).toBe("Finished work is offered without an independent review.");
  });

  it.each([
    ["runs the review with only the crew model", [{ id: "swe-2", name: "SWE 2" }], false],
    ["points to Quick care without any model", [], true],
  ])("%s when builders run in the cloud", async (_, models, blocked) => {
    await act(async () => root.unmount());
    root = createRoot(container);
    offered = models;
    withProject({ workerLocation: "cloud" });
    await openProjects();

    const help = container.querySelector(".project-review-help")?.textContent;
    expect(help?.includes("Set Care to Quick")).toBe(blocked);
    expect(help?.includes("Finished work is reviewed before it is offered.")).toBe(!blocked);
  });

  it("saves the care level and the reviewer model for the project", async () => {
    await choose("harbor care", "quick");
    expect(invokeMock).toHaveBeenCalledWith(...asked("setProjectCare", { projectId: "p1", care: "quick" }));
    expect(select("harbor care").value).toBe("quick");

    await choose("harbor reviewer model", "opus");
    expect(invokeMock).toHaveBeenCalledWith(...asked("setProjectReviewerModel", { projectId: "p1", model: "opus" }));
    expect(select("harbor reviewer model").value).toBe("opus");

    await choose("harbor reviewer model", "");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setProjectReviewerModel", { projectId: "p1", model: null }));
  });

  it("shows a refused change on the project and keeps the saved value", async () => {
    refuse = true;
    await choose("harbor reviewer model", "opus");
    expect(container.querySelector(".settings-error")?.textContent).toBe(refusal);
    expect(select("harbor reviewer model").value).toBe("");

    refuse = false;
    await choose("harbor reviewer model", "opus");
    expect(container.querySelector(".settings-error")).toBeNull();
  });
});

describe("project finish mode", () => {
  it("starts at Land here and says what Pull request sends to GitHub once chosen", async () => {
    expect(select("harbor finish mode").value).toBe("land");
    expect(container.textContent).toContain("Nothing is pushed.");

    refuse = true;
    await choose("harbor finish mode", "pullRequest");
    expect(container.querySelector(".settings-error")?.textContent).toBe("project not found");
    expect(select("harbor finish mode").value).toBe("land");

    refuse = false;
    await choose("harbor finish mode", "pullRequest");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setProjectFinishMode", { projectId: "p1", finishMode: "pullRequest" }));
    expect(select("harbor finish mode").value).toBe("pullRequest");
    expect(container.textContent).toContain("crewdeck pushes its branch to origin and opens a pull request");
    expect(container.textContent).toContain("It is merged only when you press Merge on its card.");
  });

  it("offers a second target only for pull requests and saves it", async () => {
    const branch = () => container.querySelector<HTMLInputElement>('input[aria-label="harbor second target branch"]');
    const press = (name: string) =>
      act(async () => container.querySelector<HTMLButtonElement>(`button[aria-label="${name}"]`)?.click());
    expect(branch()).toBeNull();
    await choose("harbor finish mode", "pullRequest");
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(branch(), "test/integration");
      branch()?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await press("Save the second target of harbor");
    expect(invokeMock).toHaveBeenLastCalledWith(
      ...asked("setSecondTarget", {
        projectId: "p1",
        branch: "test/integration",
        firstDraft: true,
        firstLabel: null,
        firstAssignee: null,
      }),
    );
    await press("Turn off the second target of harbor");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("removeSecondTarget", { projectId: "p1" }));
    expect(branch()?.value).toBe("");
  });

  it("offers tickets only with an Azure DevOps organization, saves them and switches comments", async () => {
    const address = () => container.querySelector<HTMLInputElement>('input[aria-label="harbor Azure DevOps project"]');
    const press = (name: string) =>
      act(async () => container.querySelector<HTMLButtonElement>(`button[aria-label="${name}"]`)?.click());
    const type = (text: string) =>
      act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(address(), text);
        address()?.dispatchEvent(new Event("input", { bubbles: true }));
      });
    const save = "Save the Azure DevOps project of harbor";
    const byItself = "harbor sends ticket comments by itself";
    expect(address()).toBeNull();

    codeHostList = [
      { id: "h1", kind: "azureDevOps", address: "dev.azure.com/example", token: { kind: "saved", updatedAtMs: 1 } },
    ];
    await act(async () => root.unmount());
    root = createRoot(container);
    await openProjects();
    expect(address()?.placeholder).toBe("dev.azure.com/example/my-project");
    expect(container.querySelector(`[aria-label="${byItself}"]`)).toBeNull();
    await type("dev.azure.com/example/Shop");
    refuse = true;
    await press(save);
    expect(container.querySelector(".project-tickets .settings-error")?.textContent).toBe(refusal);
    expect(container.querySelectorAll(".settings-error")).toHaveLength(1);

    refuse = false;
    await press(save);
    expect(invokeMock).toHaveBeenLastCalledWith(
      ...asked("setTicketSettings", { projectId: "p1", address: "dev.azure.com/example/Shop", sendComments: false }),
    );
    expect(container.textContent).toContain("Every comment, state change and new work item asks with a card");
    await press(byItself);
    expect(invokeMock).toHaveBeenLastCalledWith(
      ...asked("setTicketSettings", { projectId: "p1", address: "dev.azure.com/example/Shop", sendComments: true }),
    );
    expect(container.textContent).toContain("A comment on the task's own ticket goes without a card.");
    await press("Turn off the tickets of harbor");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("removeTicketSettings", { projectId: "p1" }));
    expect(address()?.value).toBe("");
  });

  it("shows why a second target is refused next to its branch, and other refusals at the end of the project", async () => {
    const branch = () => container.querySelector<HTMLInputElement>('input[aria-label="harbor second target branch"]')!;
    const errors = () => [...container.querySelectorAll(".settings-error")];
    const isBefore = (first: Element, second: Element) =>
      (first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
    const nextField = () => container.querySelector('input[aria-label="Label of the first pull request of harbor"]')!;
    const save = () =>
      act(async () =>
        container.querySelector<HTMLButtonElement>('button[aria-label="Save the second target of harbor"]')!.click(),
      );
    await choose("harbor finish mode", "pullRequest");
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(branch(), "test/nope");
      branch().dispatchEvent(new Event("input", { bubbles: true }));
    });

    refuse = true;
    await save();
    expect(errors().map((error) => error.textContent)).toEqual([refusal]);
    expect(isBefore(branch(), errors()[0])).toBe(true);
    expect(isBefore(errors()[0], nextField())).toBe(true);

    await act(async () => container.querySelector<HTMLButtonElement>('button[aria-label="harbor share cards"]')!.click());
    expect(errors().map((error) => error.textContent)).toEqual([refusal]);
    expect(isBefore(nextField(), errors()[0])).toBe(true);

    refuse = false;
    await save();
    expect(errors()).toEqual([]);
  });
});

describe("sharing cards", () => {
  const shared = (cardId: string, title: string, url: string | null) => ({
    cardId,
    title,
    projectName: "harbor",
    account: "octo-tester",
    url,
    sharedAtMs: 1,
  });
  const button = (label: string) => container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);

  it("is off until it is turned on for the project", async () => {
    const control = () => button("harbor share cards");
    expect(control()?.getAttribute("aria-checked")).toBe("false");
    expect(container.textContent).toContain("Cards of this project cannot be shared.");

    refuse = true;
    await act(async () => control()?.click());
    expect(control()?.getAttribute("aria-checked")).toBe("false");
    expect(container.querySelector(".settings-error")?.textContent).toBe(refusal);

    refuse = false;
    await act(async () => control()?.click());
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setShareCards", { projectId: "p1", on: true }));
    expect(control()?.getAttribute("aria-checked")).toBe("true");
    expect(container.textContent).toContain("Nothing is sent before you press Create link.");
  });

  it("lists shared cards, also without their project, and removes one link at a time", async () => {
    expect(container.querySelector(".shared-cards")).toBeNull();
    view = {
      ...view,
      projects: [],
      sharedCards: [shared("c1", "Which cache?", "https://gist.github.com/abc"), shared("c2", "Findings", null)],
    };
    act(() => root.unmount());
    root = createRoot(container);
    await openProjects();
    const list = () => container.querySelector(".shared-cards");
    expect(list()?.textContent).toContain("https://gist.github.com/abc");
    expect(list()?.textContent).toContain("from the GitHub account octo-tester");
    expect(list()?.textContent).toContain("GitHub did not confirm this link");

    refuse = true;
    await act(async () => button("Remove the link of Which cache?")?.click());
    expect(list()?.querySelector(".settings-error")?.textContent).toBe("GitHub could not be reached");
    expect(list()?.textContent).toContain("Which cache?");

    refuse = false;
    await act(async () => button("Remove the link of Which cache?")?.click());
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("removeCardLink", { cardId: "c1" }));
    expect(list()?.textContent).not.toContain("Which cache?");
    expect(list()?.textContent).toContain("Findings");
  });

  it("lets only the row of a link that is being created wait", async () => {
    let finish = () => {};
    sharingReply = new Promise((resolve) => {
      finish = resolve;
    });
    view = {
      ...view,
      sharedCards: [shared("c1", "Which cache?", null), shared("c2", "Findings", null)],
      creatingLink: "c1",
    };
    act(() => root.unmount());
    root = createRoot(container);
    await openProjects();
    const row = (title: string) =>
      [...container.querySelectorAll(".shared-cards .settings-row")].find((item) => item.textContent?.includes(title));
    expect(row("Which cache?")?.textContent).toContain("Creating link...");
    expect(row("Which cache?")?.textContent).not.toContain("GitHub did not confirm this link");
    expect(button("Remove the link of Which cache?")).toBeNull();
    expect(row("Findings")?.textContent).toContain("GitHub did not confirm this link");
    expect(button("Remove the link of Findings")).not.toBeNull();
    await act(async () => button("harbor share cards")?.click());
    expect(button("harbor share cards")?.getAttribute("aria-checked")).toBe("true");
    expect(row("Which cache?")?.textContent).toContain("Creating link...");

    view = {
      ...view,
      sharedCards: [shared("c1", "Which cache?", "https://gist.github.com/abc"), shared("c2", "Findings", null)],
      creatingLink: null,
    };
    await act(async () => finish());
    expect(row("Which cache?")?.textContent).toContain("https://gist.github.com/abc");
    expect(button("Remove the link of Which cache?")).not.toBeNull();
  });

  it("lists a link whose share had only just started when settings opened", async () => {
    let finish = () => {};
    sharingReply = new Promise((resolve) => {
      finish = resolve;
    });
    view = { ...view, creatingLink: "c1" };
    act(() => root.unmount());
    root = createRoot(container);
    await openProjects();
    expect(container.querySelector(".shared-cards")).toBeNull();

    view = { ...view, sharedCards: [shared("c1", "Which cache?", "https://gist.github.com/abc")], creatingLink: null };
    await act(async () => finish());
    expect(container.querySelector(".shared-cards")?.textContent).toContain("https://gist.github.com/abc");
  });

  it("finds a shared card in the settings search", async () => {
    view = { ...view, sharedCards: [shared("c1", "Which cache?", "https://gist.github.com/abc")] };
    act(() => root.unmount());
    root = createRoot(container);
    await openProjects();
    const find = container.querySelector<HTMLInputElement>('input[aria-label="Find a setting"]');
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(find, "which cache");
      find?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(button("Remove the link of Which cache?")).not.toBeNull();
  });
});

describe("project worker location", () => {
  it("shows a refused change on the project, then saves the next choice", async () => {
    refuse = true;
    await choose("harbor worker location", "cloud");
    expect(container.querySelector(".settings-error")?.textContent).toBe("project not found");
    expect(select("harbor worker location").value).toBe("local");

    refuse = false;
    await choose("harbor worker location", "cloud");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setProjectWorkerLocation", { projectId: "p1", workerLocation: "cloud" }));
    expect(container.querySelector(".settings-error")).toBeNull();
    expect(select("harbor worker location").value).toBe("cloud");
  });

  it("is offered only while the crew agent is Devin", async () => {
    const offersLocation = () => container.querySelector('select[aria-label="harbor worker location"]') !== null;
    expect(offersLocation()).toBe(true);

    await choose("harbor crew agent", "claude");
    expect(offersLocation()).toBe(false);

    await choose("harbor crew agent", "devin");
    expect(offersLocation()).toBe(true);
  });
});

describe("model choices in Agents", () => {
  it("leaves the choice of a model to the project rows", async () => {
    await openSection("Agents");
    for (const agent of ["Devin", "Claude", "Codex"]) {
      expect(container.querySelector(`[aria-label="${agent} model"]`)).toBeNull();
    }
    expect([...container.querySelectorAll("select")].map((found) => found.getAttribute("aria-label"))).toEqual([
      "Assistant agent",
      "Reviewer agent",
    ]);
    await openSection("Projects");
    expect(select("harbor reviewer model").disabled).toBe(false);
  });
});

describe("the Claude builder model", () => {
  const label = "harbor Claude builder model";
  const values = (name: string) => [...select(name).options].map((option) => option.textContent);
  const offersModel = () => container.querySelector(`select[aria-label="${label}"]`) !== null;
  const button = (name: string) =>
    [...container.querySelectorAll("button")].find((found) => found.textContent === name);

  async function type(name: string, value: string) {
    await choose(name, "type-a-name");
    await act(async () => {
      const input = container.querySelector<HTMLInputElement>(`input[aria-label="${name} name"]`);
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, value);
      input?.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  it("is offered only while the crew agent is Claude, with Automatic as the default", async () => {
    expect(offersModel()).toBe(false);
    await choose("harbor crew agent", "claude");
    expect(values(label)).toEqual(["Automatic", "Opus", "Sonnet", "Type a model name…"]);
    expect(select(label).value).toBe("");
    expect(container.textContent).toContain("Running ones keep their model.");

    await choose(label, "sonnet");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setProjectBuilderModel", { projectId: "p1", model: "sonnet" }));
  });

  it("saves a typed full name and goes back to Automatic", async () => {
    await choose("harbor crew agent", "claude");
    await type(label, "  claude-opus-5-6 ");
    await act(async () => button("Save")?.click());
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setProjectBuilderModel", { projectId: "p1", model: "claude-opus-5-6" }));
    expect(select(label).value).toBe("claude-opus-5-6");
    expect(values(label)).toContain("claude-opus-5-6");

    await choose(label, "");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setProjectBuilderModel", { projectId: "p1", model: null }));
  });

  it("leaves the saved model alone when typing is cancelled", async () => {
    await choose("harbor crew agent", "claude");
    await type(label, "claude-opus-5-6");
    await act(async () => button("Cancel")?.click());
    expect(select(label).value).toBe("");
    expect(invokeMock).not.toHaveBeenCalledWith(...asked("setProjectBuilderModel", expect.anything()));
  });

  it("says when the picked reviewer is the builder's model", async () => {
    await openSection("Agents");
    await choose("Reviewer agent", "claude");
    await openSection("Projects");
    await choose("harbor crew agent", "claude");
    await type(label, "claude-opus-5-6");
    await act(async () => button("Save")?.click());
    expect(values("harbor reviewer model")).toEqual(["Automatic", "Opus", "Sonnet", "Type a model name…"]);

    await type("harbor reviewer model", "claude-opus-5-6");
    await act(async () => button("Save")?.click());
    expect(container.querySelector(".project-review-help")?.textContent).toContain(
      "claude-opus-5-6 is the builder's model, so crewdeck chooses a different one",
    );

    await type("harbor reviewer model", "claude-opus-5-5");
    await act(async () => button("Save")?.click());
    expect(container.querySelector(".project-review-help")?.textContent).toContain(
      "Finished work is reviewed before it is offered",
    );
  });

  it("says that a typed Claude reviewer model is not offered once Devin runs the review", async () => {
    await openSection("Agents");
    await choose("Reviewer agent", "claude");
    await openSection("Projects");
    await type("harbor reviewer model", "claude-opus-5-6");
    await act(async () => button("Save")?.click());
    expect(values("harbor reviewer model")).toContain("claude-opus-5-6");

    await openSection("Agents");
    await choose("Reviewer agent", "devin");
    await openSection("Projects");
    expect(select("harbor reviewer model").value).toBe("claude-opus-5-6");
    expect(values("harbor reviewer model")).toContain("claude-opus-5-6 (not offered now)");
  });

  it.each([
    [null, "claude-opus-5-6", false, undefined],
    [null, "claude-opus-5-5", false, undefined],
    ["claude-opus-5-6", "opus", false, undefined],
    [null, "claude-opus-5-6", false, "claude-opus-5-5"],
    [null, "claude-opus-5-5", true, "claude-opus-5-5"],
    ["claude-opus-5-6", "opus", false, "claude-opus-5-5"],
    ["claude-opus-5-5", "opus", true, "claude-opus-5-5"],
  ])("with builder %s and reviewer %s, says they are the same: %s (opus is %s)", (builder, reviewer, same, opus) => {
    const status = {
      ...claude,
      models: claude.models.map((model) => (model.id === "opus" ? { ...model, resolvedModel: opus } : model)),
    };
    const builderNames = knownModelNames(builder ?? "opus", status.models);
    const help = reviewHelp({ ...project, reviewerModel: reviewer }, "claude", status, builderNames, false);
    expect(help.includes("is the builder's model")).toBe(same);
    const offeredIds = reviewerModelChoices(null, status.models, builderNames, true, "claude").map((choice) => choice.value);
    expect(offeredIds.includes("opus")).toBe(builder === "claude-opus-5-6");
  });
});

describe("assistant and reviewer agents", () => {
  const values = (label: string) => [...select(label).options].map((option) => option.textContent);

  it("offers Devin and Claude, with an automatic reviewer that follows the assistant", async () => {
    await openSection("Agents");
    expect(values("Assistant agent")).toEqual(["Devin", "Claude"]);
    expect(values("Reviewer agent")).toEqual(["Automatic", "Devin", "Claude"]);
    expect(container.textContent).toContain("Automatic follows the assistant, now Devin.");

    await choose("Assistant agent", "claude");
    expect(invokeMock).toHaveBeenCalledWith(...asked("setAssistantAgent", { agent: "claude" }));
    expect(select("Assistant agent").value).toBe("claude");
    expect(container.textContent).toContain("Automatic follows the assistant, now Claude.");
  });

  it("lists the reviewer models of the agent that runs the review", async () => {
    expect(values("harbor reviewer model")).toEqual(["Automatic", "Opus"]);
    await openSection("Agents");
    await choose("Reviewer agent", "claude");
    expect(invokeMock).toHaveBeenCalledWith(...asked("setReviewerAgent", { agent: "claude" }));
    await openSection("Projects");
    expect(values("harbor reviewer model")).toEqual(["Automatic", "Opus", "Sonnet", "Type a model name…"]);

    await openSection("Agents");
    await choose("Reviewer agent", "");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setReviewerAgent", { agent: null }));
  });

  it("shows a refused change and keeps the saved assistant", async () => {
    await openSection("Agents");
    refuse = true;
    await choose("Assistant agent", "claude");
    expect(container.querySelector(".settings-error")?.textContent).toBe(refusal);
    expect(select("Assistant agent").value).toBe("devin");
  });

  it("says when no assistant is chosen yet", async () => {
    await act(async () => root.unmount());
    root = createRoot(container);
    view = { ...view, assistantAgent: null };
    await openProjects();
    await openSection("Agents");
    expect(values("Assistant agent")).toEqual(["Not chosen yet", "Devin", "Claude"]);
  });

  async function openWithoutAnAssistant(section: string) {
    await act(async () => root.unmount());
    root = createRoot(container);
    view = { ...view, assistantAgent: null };
    await openProjects();
    await openSection(section);
  }

  async function press(name: string) {
    const button = [...container.querySelectorAll("button")].find((found) => found.textContent === name);
    await act(async () => button?.click());
  }

  it("shows the assistant that an agent check settled on", async () => {
    await openWithoutAnAssistant("Agents");
    settleOnCheck = "claude";
    await press("Check again");
    expect(values("Assistant agent")).toEqual(["Devin", "Claude"]);
    expect(select("Assistant agent").value).toBe("claude");
    expect(container.textContent).toContain("Automatic follows the assistant, now Claude.");
  });

  it("shows the assistant that a refused project settled on", async () => {
    await openWithoutAnAssistant("Projects");
    settleOnCheck = "claude";
    const path = container.querySelector<HTMLInputElement>('input[placeholder="/path/to/repo"]');
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(path, "/tmp/plain");
      path?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => path?.parentElement?.querySelector<HTMLButtonElement>(".btn.primary")?.click());
    expect(container.textContent).toContain("not a git repository");
    await openSection("Agents");
    expect(select("Assistant agent").value).toBe("claude");
  });

  it("keeps a newer choice when an older settings read arrives late", async () => {
    await openSection("Agents");
    let arrive = () => {};
    settingsReply = new Promise((resolve) => {
      arrive = resolve;
    });
    await press("Check again");
    await choose("Assistant agent", "claude");
    expect(select("Assistant agent").value).toBe("claude");
    const shown: string[] = [];
    const observer = new MutationObserver(() => shown.push(select("Assistant agent").value));
    observer.observe(container, { subtree: true, childList: true, characterData: true, attributes: true });
    await act(async () => arrive());
    observer.disconnect();
    expect(shown).not.toContain("devin");
    expect(select("Assistant agent").value).toBe("claude");
  });
});

describe("remembered commands", () => {
  const input = () => {
    const found = container.querySelector<HTMLInputElement>('input[aria-label="harbor command to remember"]');
    if (!found) {
      throw new Error("no command input");
    }
    return found;
  };
  const button = (label: string) => {
    const found = container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
    if (!found) {
      throw new Error(`no button ${label}`);
    }
    return found;
  };
  const listed = () => [...container.querySelectorAll(".remembered-list code")].map((entry) => entry.textContent);

  async function type(text: string) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input(), text);
      input().dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  it("starts empty, suggests nothing and says how powerful a remembered command is", () => {
    expect(listed()).toEqual([]);
    expect(input().value).toBe("");
    expect(input().placeholder).toBe("Exact command");
    expect(button("Remember this command for harbor").disabled).toBe(true);
    expect(container.querySelector(".remembered-commands")?.textContent).toContain(
      "also runs code the crewmate has just written",
    );
  });

  it("adds the exact text, lists it for its own project only and deletes it", async () => {
    view = {
      ...view,
      rememberedCommands: [{ projectId: "p2", command: "make other", createdAtMs: 1 }],
    };
    await type("cargo test  --locked ");
    await act(async () => button("Remember this command for harbor").click());
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("rememberCommand", { projectId: "p1", command: "cargo test  --locked " }));
    expect(listed()).toEqual(["cargo test  --locked "]);
    expect(input().value).toBe("");

    await act(async () => button("Delete cargo test  --locked  from harbor").click());
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("forgetCommand", { projectId: "p1", command: "cargo test  --locked " }));
    expect(listed()).toEqual([]);
  });

  it("keeps the text and shows the reason when a command is refused", async () => {
    refuse = true;
    await type("npm test; id");
    await act(async () => button("Remember this command for harbor").click());
    expect(container.querySelector(".settings-error")?.textContent).toBe(refusal);
    expect(input().value).toBe("npm test; id");
    expect(listed()).toEqual([]);
  });

  it("says that Codex does not use them", async () => {
    await choose("harbor crew agent", "codex");
    expect(container.querySelector(".remembered-commands")?.textContent).toContain("Codex always asks");
  });
});

describe("required checks", () => {
  const command = () =>
    container.querySelector<HTMLInputElement>('input[aria-label="harbor required check to add"]') as HTMLInputElement;
  const press = (label: string) =>
    act(async () => container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)?.click());

  async function add(text: string) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(command(), text);
      command().dispatchEvent(new Event("input", { bubbles: true }));
    });
    await press("Add this required check to harbor");
  }

  it("saves a check for its project and cleans the check folder", async () => {
    await add("npm test");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("addProjectCheck", { projectId: "p1", command: "npm test", minutes: 30 }));
    expect(container.querySelector(".project-checks code")?.textContent).toBe("npm test");
    await press("Clean the check folder of harbor");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("cleanCheckFolder", { projectId: "p1" }));
    expect(container.querySelector(".check-folder [role=status]")?.textContent).toContain("is removed");
  });

  it("shows why a check is refused and keeps its text", async () => {
    refuse = true;
    await add("npm test && id");
    expect(container.querySelector(".settings-error")?.textContent).toBe(refusal);
    expect(command().value).toBe("npm test && id");
  });
});
