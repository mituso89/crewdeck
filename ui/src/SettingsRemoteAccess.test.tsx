// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { ComputerView, SetAppSwitch, SettingsView } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { SettingsPage } from "./SettingsPage";
import { answering, asked } from "./testCore";

const byPolicy =
  "remote access is turned off on this computer by /etc/crewdeck/policy.json; only an administrator can change that";
const notReadable =
  "remote access counts as turned off on this computer, because crewdeck could not read /etc/crewdeck/policy.json: Permission denied";

const mini: ComputerView = {
  id: "mini",
  name: "mac-mini",
  address: "mac-mini",
  connection: {
    kind: "notConnected",
    problem: { message: "crewdeck does not connect to mac-mini.", command: null, update: null, versionsDiffer: false, stillRuns: false },
    tryingAgain: false,
    publicHost: null,
  },
  copy: { kind: "off" },
};

let problem: string | null;
let view: SettingsView;
let container: HTMLElement;
let root: Root;

const text = () => container.textContent ?? "";
const form = () => container.querySelector('form[aria-label="New computer"]');

function letIn(): HTMLButtonElement {
  const found = container.querySelector<HTMLButtonElement>('[role="switch"][aria-label="Let my other computers in"]');
  if (!found) {
    throw new Error("no switch for other computers");
  }
  return found;
}

const letInRow = () => letIn().closest("section")?.textContent ?? "";

async function open() {
  await act(async () => root.render(<SettingsPage initialSection="computers" onClose={() => undefined} />));
}

async function search(words: string) {
  const field = container.querySelector<HTMLInputElement>('input[aria-label="Find a setting"]');
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(field, words);
    field?.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  view = {
    anthropicKey: null,
    assistantAgent: "devin",
    reviewerAgent: null,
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
    letComputersIn: true,
    insideWsl: false,
  };
  invokeMock.mockImplementation(
    answering((name: string, input: SetAppSwitch) => {
      switch (name) {
        case "remote_access_problem":
          return problem;
        case "computers":
          return [mini];
        case "settings":
          return view;
        case "setAppSwitch":
          view = { ...view, [input.switch]: input.on };
          return view;
        case "copies":
          return { holders: [] };
        case "cardSharing":
          return null;
        default:
          return [];
      }
    }),
  );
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
  vi.unstubAllGlobals();
});

it.each([
  ["the section", byPolicy, null],
  ["the section", notReadable, null],
  ["the search", byPolicy, "remote"],
  ["the search", notReadable, "ssh"],
])("lets a person only turn the switch off in %s while %s", async (_place, reason, words) => {
  problem = reason;
  await open();
  if (words) {
    await search(words);
  }
  const notice = container.querySelector('[role="status"]');
  expect(text()).toContain("Remote access is off");
  expect(notice?.textContent).toBe(`R${reason.slice(1)}.`);
  expect(form()).toBeNull();
  expect(container.querySelector('button[aria-label="Remove mac-mini"]')).not.toBeNull();
  expect(letIn().getAttribute("aria-checked")).toBe("true");
  expect(letIn().disabled).toBe(false);

  await act(async () => letIn().click());
  expect(invokeMock).toHaveBeenCalledWith(...asked("setAppSwitch", { switch: "letComputersIn", on: false }));
  expect(letIn().getAttribute("aria-checked")).toBe("false");
  expect(letIn().disabled).toBe(true);
  expect(letInRow()).toContain(reason);
});

it.each(["remote access is off", "administrator", "add a computer"])(
  "finds the notice by %s",
  async (words) => {
    problem = byPolicy;
    await open();
    await search(words);
    expect(container.querySelector('[role="status"]')?.textContent).toContain("/etc/crewdeck/policy.json");
    expect(form()).toBeNull();
  },
);

it("follows the policy when the window comes to the front again", async () => {
  problem = byPolicy;
  view = { ...view, letComputersIn: false };
  await open();
  expect(letIn().disabled).toBe(true);
  problem = null;
  await act(async () => window.dispatchEvent(new Event("focus")));
  expect(text()).not.toContain("Remote access is off");
  expect(letIn().disabled).toBe(false);
  expect(form()).not.toBeNull();
  await search("ssh");
  expect(text()).not.toContain("Remote access is off");
  expect(form()).not.toBeNull();
});

it.each([null, byPolicy])("follows the policy with the list of computers while the page stays open, from %s", async (before) => {
  problem = before;
  await open();
  problem = before === null ? byPolicy : null;
  await act(async () => {
    for (const [event, changed] of listenMock.mock.calls) {
      if (event === "computers-changed") {
        changed({});
      }
    }
  });
  expect(text().includes("Remote access is off")).toBe(problem !== null);
  expect(form() === null).toBe(problem !== null);
});

it("follows the policy by itself while the page stays open and stops when it closes", async () => {
  vi.useFakeTimers();
  try {
    problem = null;
    await open();
    expect(form()).not.toBeNull();
    problem = byPolicy;
    await act(async () => vi.advanceTimersByTimeAsync(10_000));
    expect(text()).toContain("Remote access is off");
    expect(form()).toBeNull();
    problem = null;
    await act(async () => vi.advanceTimersByTimeAsync(10_000));
    expect(form()).not.toBeNull();
    await act(async () => root.render(null));
    invokeMock.mockClear();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(invokeMock).not.toHaveBeenCalledWith("remote_access_problem");
  } finally {
    vi.useRealTimers();
  }
});
