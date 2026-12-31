// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Direction, Project, SettingsView } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { SettingsPage } from "./SettingsPage";
import { directionsIntro } from "./settingsState";
import { answering, asked } from "./testCore";

const harbor: Project = {
  id: "p1",
  name: "harbor",
  repoPath: "/repos/harbor",
  care: "default",
  workerLocation: "local",
finishMode: "land", shareCards: false,
  reviewerModel: null,
  claudeBuilderModel: null,
  crewAgent: "devin",
  createdAtMs: 1,
};

const view: SettingsView = {
  anthropicKey: null,
  projects: [harbor],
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

interface Args {
  directionId?: string;
  projectId: string | null;
  text: string;
}

let kept: Direction[];
let refusal: string | null;
let container: HTMLElement;
let root: Root;

function direction(id: string, projectId: string | null, text: string): Direction {
  return { id, projectId, text, createdAtMs: 1, updatedAtMs: 1 };
}

async function backend(command: string, input?: Args) {
  if (command === "settings") {
    return view;
  }
  if (command === "checkAgents") {
    return [];
  }
  if (command === "directions") {
    return kept;
  }
  if (refusal) {
    throw { message: refusal };
  }
  switch (command) {
    case "addDirection":
      kept = [...kept, direction("d9", input?.projectId ?? null, input?.text ?? "")];
      return kept;
    case "updateDirection":
      kept = kept.map((item) =>
        item.id === input?.directionId
          ? { ...item, projectId: input.projectId, text: input.text }
          : item,
      );
      return kept;
    case "deleteDirection":
      kept = kept.filter((item) => item.id !== input?.directionId);
      return kept;
    default:
      throw new Error(`unexpected command ${command}`);
  }
}

function button(name: string): HTMLButtonElement {
  const found = [...container.querySelectorAll("button")].find(
    (item) => item.getAttribute("aria-label") === name || item.textContent === name,
  );
  if (!found) {
    throw new Error(`no button ${name}`);
  }
  return found;
}

const click = (name: string) => act(async () => button(name).click());

async function fill(label: string, value: string) {
  const field = container.querySelector<HTMLInputElement>(`[aria-label="${label}"]`);
  if (!field) {
    throw new Error(`no field ${label}`);
  }
  const setValue = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")?.set;
  await act(async () => {
    setValue?.call(field, value);
    field.dispatchEvent(new Event(field.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
  });
}

const rows = () =>
  [...container.querySelectorAll(".direction-title")].map((title) => [
    title.textContent,
    title.closest(".settings-row")?.querySelector(".settings-row-sentence")?.textContent,
  ]);

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  kept = [direction("d1", null, "write the tests first"), direction("d2", "p1", "never use tabs")];
  refusal = null;
  invokeMock.mockReset();
  invokeMock.mockImplementation(answering(backend));
  listenMock.mockReset();
  listenMock.mockResolvedValue(() => {});
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root.render(<SettingsPage initialSection="general" onClose={() => {}} />));
  await click("Directions");
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

describe("directions in settings", () => {
  it("lists each direction with its scope under the intro", () => {
    expect(rows()).toEqual([
      ["write the tests first", "All projects"],
      ["never use tabs", "harbor"],
    ]);
    expect(container.textContent).toContain(directionsIntro);
  });

  it("adds one for a project and clears the form", async () => {
    await fill("New direction text", "small commits");
    await fill("New direction scope", "p1");
    await click("Add");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("addDirection", { projectId: "p1", text: "small commits" }));
    expect(rows()).toContainEqual(["small commits", "harbor"]);
    expect(container.querySelector<HTMLTextAreaElement>("textarea")?.value).toBe("");
  });

  it("edits the text and the scope", async () => {
    await click("Edit never use tabs");
    await fill("Edit direction text", "use spaces");
    await fill("Edit direction scope", "");
    await click("Save");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("updateDirection", { directionId: "d2", projectId: null, text: "use spaces" }));
    expect(rows()).toContainEqual(["use spaces", "All projects"]);
  });

  it("deletes only after a second press", async () => {
    await click("Delete never use tabs");
    expect(kept).toHaveLength(2);
    await click("Keep");
    expect(rows()).toHaveLength(2);
    await click("Delete never use tabs");
    await act(async () => container.querySelector<HTMLButtonElement>(".btn.danger")?.click());
    expect(rows()).toEqual([["write the tests first", "All projects"]]);
  });

  it("shows why a direction was refused and keeps what was typed", async () => {
    refusal = "there are already 20 directions for all projects, which is the limit";
    await fill("New direction text", "one more");
    await click("Add");
    expect(container.querySelector(".settings-error")?.textContent).toBe(refusal);
    expect(container.querySelector<HTMLTextAreaElement>("textarea")?.value).toBe("one more");
  });

  it("follows a direction the assistant saved while the page is open", async () => {
    kept = [...kept, direction("d3", null, "saved from the chat")];
    const changed = listenMock.mock.calls.find(([name]) => name === "store-changed");
    await act(async () => changed?.[1]({ payload: {} }));
    expect(rows()).toHaveLength(3);
  });

  it("is found by the settings search", async () => {
    await fill("Find a setting", "tabs");
    expect(rows()).toEqual([["never use tabs", "harbor"]]);
  });
});
