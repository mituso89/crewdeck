// @vitest-environment jsdom

import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ChangedComputer, ComputerSignIns, LeavingProject, OtherComputer, Project } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { CoreOf } from "./core";
import { noOthers, OthersContext } from "./others";
import { AddProjectRow, ProjectRunsOn, SignInsThere } from "./SettingsRunsOn";
import { answering } from "./testCore";

const project: Project = {
  id: "project-1",
  name: "harbor",
  repoPath: "/repos/harbor",
  care: "default",
  workerLocation: "local",
  crewAgent: "claude",
  finishMode: "land",
  shareCards: false,
  createdAtMs: 1,
};
const snapshot = { lastSeq: 0, projects: [], tasks: [], taskKeys: [], openCards: [], activity: [], exchange: null };
const mini: OtherComputer = { id: "mini", name: "mac-mini", reachable: true, takenOver: false, seenAtMs: 1, snapshot };
const dell: OtherComputer = { ...mini, id: "dell", name: "dell", reachable: false };

let leaving: LeavingProject;
let changed: ChangedComputer;
let signIns: ComputerSignIns;
let container: HTMLElement;
let root: Root;
const failedLater = vi.fn();

const calls = (command: string) => invokeMock.mock.calls.filter(([name]) => name === command).map(([, sent]) => sent);

async function render(node: ReactNode, list: OtherComputer[], computer: OtherComputer | null = null) {
  await act(async () =>
    root.render(
      <OthersContext.Provider value={{ ...noOthers, list }}>
        <CoreOf computer={computer}>{node}</CoreOf>
      </OthersContext.Provider>,
    ),
  );
}

function labelled<T extends HTMLElement>(name: string): T {
  const found = [...container.querySelectorAll<T>("button, input, select")].find(
    (item) => item.getAttribute("aria-label") === name || item.textContent === name,
  );
  if (!found) {
    throw new Error(`nothing called ${name}`);
  }
  return found;
}

async function put(name: string, value: string) {
  const field = labelled<HTMLInputElement | HTMLSelectElement>(name);
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")?.set?.call(field, value);
    field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}

async function click(name: string) {
  await act(async () => labelled(name).click());
}

beforeEach(() => {
  leaving = {
    copy: {
      name: "harbor",
      care: "default",
      workerLocation: "local",
      crewAgent: "claude",
      finishMode: "land",
      shareCards: false,
      checks: [],
      rememberedCommands: [],
      directions: [],
    },
    openTasks: 0,
    hooks: 1,
    schedules: 2,
  };
  changed = { kind: "changed", project: { ...project, id: "project-2" } };
  signIns = { signIns: [], codeHosts: [] };
  const answer = answering(async (name: string) => {
    switch (name) {
      case "leavingProject":
        return leaving;
      case "request_on_computer":
        return { kind: "leavingProject", value: leaving };
      case "change_computer":
        return changed;
      case "choose_project_folder":
        return "/repos/chosen";
      case "computer_sign_ins":
        return signIns;
      default:
        return undefined;
    }
  });
  invokeMock.mockImplementation(answer);
  listenMock.mockResolvedValue(() => undefined);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  invokeMock.mockReset();
  listenMock.mockReset();
  failedLater.mockReset();
});

describe("adding a project", () => {
  it("asks for no computer while there is only this one", async () => {
    await render(<AddProjectRow computer={null} onAdd={async () => undefined} onFailedLater={failedLater} />, []);
    expect(container.querySelector('select[aria-label="Runs on"]')).toBeNull();
    expect(labelled("Choose folder")).toBeDefined();
  });

  it("clones a repository on the chosen computer and cannot choose one out of reach", async () => {
    const onAdd = vi.fn().mockResolvedValue(undefined);
    await render(<AddProjectRow computer={null} onAdd={onAdd} onFailedLater={failedLater} />, [mini, dell]);
    const options = [...labelled<HTMLSelectElement>("Runs on").options].map((item) => [item.textContent, item.disabled]);
    expect(options).toEqual([
      ["This computer", false],
      ["mac-mini", false],
      ["dell (out of reach)", true],
    ]);
    await put("Runs on", "mini");
    expect(container.textContent).not.toContain("Choose folder");
    await put("Where the files come from", "clone");
    expect(labelled<HTMLButtonElement>("Add").disabled).toBe(true);
    await put("Repository address", " git@github.com:acme/app.git ");
    await click("Add");
    expect(onAdd).toHaveBeenCalledExactlyOnceWith("mini", {
      kind: "clone",
      address: "git@github.com:acme/app.git",
      folder: null,
    });
    expect(labelled<HTMLInputElement>("Repository address").value).toBe("");
  });

  it("adds a folder of this computer as soon as it is picked", async () => {
    const onAdd = vi.fn().mockResolvedValue(undefined);
    await render(<AddProjectRow computer={null} onAdd={onAdd} onFailedLater={failedLater} />, []);
    await click("Choose folder");
    expect(onAdd).toHaveBeenCalledExactlyOnceWith(null, { kind: "folder", path: "/repos/chosen" });
  });

  it("keeps what was typed when it fails", async () => {
    const onAdd = vi.fn().mockRejectedValue(new Error("not a git repository"));
    await render(<AddProjectRow computer={mini} onAdd={onAdd} onFailedLater={failedLater} />, [mini]);
    await put("Project path", "/srv/app");
    await click("Add");
    expect(onAdd).toHaveBeenCalledWith("mini", { kind: "folder", path: "/srv/app" });
    expect(container.querySelector(".settings-error")?.textContent).toBe("not a git repository");
    expect(labelled<HTMLInputElement>("Project path").value).toBe("/srv/app");
  });
});

describe("changing the computer of a project", () => {
  const change = "Change the computer of harbor";

  it("says what stays behind and then adds the project there", async () => {
    const onChanged = vi.fn();
    await render(<ProjectRunsOn project={project} computer={null} onChanged={onChanged} onFailedLater={failedLater} />, [dell, mini]);
    expect(container.textContent).toContain("Runs onThis computer");
    await click(change);
    expect(container.textContent).toContain("Its 1 hook and 2 schedules do not go along");
    expect(labelled<HTMLSelectElement>("Where the files come from")).toBeDefined();
    expect(labelled<HTMLSelectElement>("New computer").value).toBe("mini");
    await put("Project path", "/srv/harbor");
    await click("Change computer");
    expect(calls("change_computer")).toEqual([
      { input: { projectId: "project-1", from: null, to: "mini", source: { kind: "folder", path: "/srv/harbor" } } },
    ]);
    expect(onChanged).toHaveBeenCalledExactlyOnceWith({
      notice: "harbor now runs on mac-mini.",
      project: changed.project,
      computerId: "mini",
      movedId: "project-1",
    });
  });

  it("brings a project back and says when it is on both computers", async () => {
    changed = { kind: "onBoth", project, reason: "The connection was lost." };
    const onChanged = vi.fn();
    await render(<ProjectRunsOn project={project} computer={mini} onChanged={onChanged} onFailedLater={failedLater} />, [mini], mini);
    await click(change);
    expect(calls("request_on_computer")).toEqual([
      { computerId: "mini", command: { kind: "leavingProject", input: { projectId: "project-1" } } },
    ]);
    await put("Project path", "/repos/harbor");
    await click("Change computer");
    expect(calls("change_computer")).toEqual([
      { input: { projectId: "project-1", from: "mini", to: null, source: { kind: "folder", path: "/repos/harbor" } } },
    ]);
    expect(onChanged).toHaveBeenCalledExactlyOnceWith({
      notice:
        "harbor was added on this computer, but it could not be removed from mac-mini: The connection was lost. Then remove it from mac-mini, so that it does not run in two places.",
      project,
      computerId: null,
      movedId: "project-1",
    });
  });

  it("only fills in a picked folder and changes nothing until the button is pressed", async () => {
    await render(<ProjectRunsOn project={project} computer={mini} onChanged={() => undefined} onFailedLater={failedLater} />, [mini], mini);
    await click(change);
    await click("Choose folder");
    expect(labelled<HTMLInputElement>("Project path").value).toBe("/repos/chosen");
    expect(calls("change_computer")).toEqual([]);
    await click("Change computer");
    expect(calls("change_computer")).toEqual([
      { input: { projectId: "project-1", from: "mini", to: null, source: { kind: "folder", path: "/repos/chosen" } } },
    ]);
  });

  it("waits for open tasks", async () => {
    leaving = { ...leaving, openTasks: 2 };
    await render(<ProjectRunsOn project={project} computer={null} onChanged={() => undefined} onFailedLater={failedLater} />, [mini]);
    await click(change);
    expect(container.textContent).toContain("This project still has 2 open tasks.");
    expect(container.querySelector("form")).toBeNull();
    await click("Keep");
    expect(container.textContent).not.toContain("open tasks");
  });

  it("is not offered without another computer", async () => {
    await render(<ProjectRunsOn project={project} computer={null} onChanged={() => undefined} onFailedLater={failedLater} />, []);
    expect(container.textContent).toBe("");
  });
});

describe("the sign-ins of another computer", () => {
  it("shows the exact command, and when it needs the computer's own screen", async () => {
    const overSsh = `ssh -t mac-mini exec '$SHELL' -lic "'gh auth login'"`;
    signIns = {
      signIns: [
        { name: "Devin", status: "signedIn", onItsOwnScreen: false },
        { name: "Claude", status: "needsSignIn", command: "claude auth login", onItsOwnScreen: true },
        { name: "GitHub (gh)", status: "needsSignIn", command: overSsh, onItsOwnScreen: false },
      ],
      codeHosts: [],
    };
    await render(<SignInsThere computerId="mini" name="mac-mini" />, [mini]);
    expect(calls("computer_sign_ins")).toEqual([]);
    await click("Check the sign-ins on mac-mini");
    const rows = [...container.querySelectorAll(".sign-in-there")].map((row) => row.textContent ?? "");
    expect(rows[0]).toBe("DevinSigned in");
    expect(rows[1]).toContain("on the screen of mac-mini itself, not through SSH");
    expect(rows[1]).toContain("claude auth login");
    expect(rows[2]).toContain(`Run this in a terminal:${overSsh}`);
  });
});
