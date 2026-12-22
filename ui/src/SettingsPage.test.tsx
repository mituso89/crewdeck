// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AgentKind, AgentStatusView, AppSwitch, Project, SettingsView } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { SettingsPage } from "./SettingsPage";
import { notificationsUnavailableNote } from "./settingsState";

const refusal = "project p1 not found";

const project: Project = {
  id: "p1",
  name: "harbor",
  repoPath: "/repos/harbor",
  care: "default",
  workerLocation: "local", finishMode: "land",
  reviewerModel: null,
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

let offered: AgentStatusView["models"];
let view: SettingsView;
let refuse: boolean;
let container: HTMLElement;
let root: Root;

function withProject(change: Partial<Project>): SettingsView {
  view = { ...view, projects: [{ ...view.projects[0], ...change }] };
  return view;
}

interface ProjectInput {
  agent?: AgentKind;
  care?: Project["care"];
  model?: string | null;
  workerLocation?: Project["workerLocation"];
  finishMode?: Project["finishMode"];
  switch?: AppSwitch;
  on?: boolean;
}

async function backend(command: string, args?: { input: ProjectInput }) {
  switch (command) {
    case "settings":
      return view;
    case "check_agents":
      return [{ ...devin, models: offered }];
    case "set_app_switch":
      if (refuse) {
        throw { message: refusal };
      }
      view = { ...view, [args?.input.switch ?? ""]: args?.input.on };
      return view;
    case "set_project_agent":
      if (refuse) {
        throw { message: refusal };
      }
      return withProject({ crewAgent: args?.input.agent });
    case "set_project_care":
      return withProject({ care: args?.input.care });
    case "set_project_reviewer_model":
      if (refuse) {
        throw { message: refusal };
      }
      return withProject({ reviewerModel: args?.input.model });
    case "set_project_worker_location":
      if (refuse) {
        throw { message: "project not found" };
      }
      return withProject({ workerLocation: args?.input.workerLocation });
    case "set_project_finish_mode":
      if (refuse) {
        throw { message: "project not found" };
      }
      return withProject({ finishMode: args?.input.finishMode });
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
    agentModels: [],
    projects: [project],
    crewModels: [
      { agent: "devin", model: "swe-2" },
      { agent: "claude", model: "opus" },
      { agent: "codex", model: null },
    ],
    notifyCards: true,
    stayAwake: true,
    notificationsUnavailable: false,
  };
  refuse = false;
  offered = devin.models;
  invokeMock.mockReset();
  invokeMock.mockImplementation(backend);
  listenMock.mockReset();
  listenMock.mockResolvedValue(() => {});
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await openProjects();
});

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
    expect(invokeMock).toHaveBeenLastCalledWith("set_app_switch", { input: { switch: name, on: false } });
    expect(toggle(label).getAttribute("aria-checked")).toBe("false");

    await act(async () => toggle(label).click());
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

    await openGeneral({ notificationsUnavailable: true });
    expect(notes()).toEqual([notificationsUnavailableNote]);

    await act(async () => toggle("Card notifications").click());
    expect(notes()).toEqual([]);
  });
});

describe("a change in the notification service", () => {
  const notes = () => [...container.querySelectorAll(".settings-note")].map((note) => note.textContent);

  async function announce(unavailable: boolean) {
    const [name, handler] = listenMock.mock.lastCall ?? [];
    expect(name).toBe("notifications-changed");
    await act(async () => handler({ payload: { unavailable } }));
  }

  async function reopen() {
    await act(async () => root.unmount());
    root = createRoot(container);
    await act(async () => root.render(<SettingsPage initialSection="general" onClose={() => {}} />));
  }

  it("shows and clears the note on the open page", async () => {
    await reopen();
    expect(notes()).toEqual([]);
    await announce(true);
    expect(notes()).toEqual([notificationsUnavailableNote]);
    await announce(false);
    expect(notes()).toEqual([]);
  });

  it("is kept when it arrives before the settings", async () => {
    let answer: (settings: SettingsView) => void = () => {};
    invokeMock.mockImplementation(() => new Promise<SettingsView>((resolve) => (answer = resolve)));
    await reopen();
    await announce(true);
    await act(async () => answer(view));
    expect(notes()).toEqual([notificationsUnavailableNote]);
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
    expect(invokeMock).toHaveBeenCalledWith("set_project_agent", { input: { projectId: "p1", agent: "claude" } });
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
    expect(invokeMock).toHaveBeenCalledWith("set_project_care", { input: { projectId: "p1", care: "quick" } });
    expect(select("harbor care").value).toBe("quick");

    await choose("harbor reviewer model", "opus");
    expect(invokeMock).toHaveBeenCalledWith("set_project_reviewer_model", {
      input: { projectId: "p1", model: "opus" },
    });
    expect(select("harbor reviewer model").value).toBe("opus");

    await choose("harbor reviewer model", "");
    expect(invokeMock).toHaveBeenLastCalledWith("set_project_reviewer_model", {
      input: { projectId: "p1", model: null },
    });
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
    expect(invokeMock).toHaveBeenLastCalledWith("set_project_finish_mode", {
      input: { projectId: "p1", finishMode: "pullRequest" },
    });
    expect(select("harbor finish mode").value).toBe("pullRequest");
    expect(container.textContent).toContain("crewdeck pushes its branch to origin and opens a GitHub pull request");
    expect(container.textContent).toContain("It is merged only when you press Merge on its card.");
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
    expect(invokeMock).toHaveBeenLastCalledWith("set_project_worker_location", {
      input: { projectId: "p1", workerLocation: "cloud" },
    });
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
