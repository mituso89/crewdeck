// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AddHook, Hook, HookRun, Project, SettingsView } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { hooksIntro } from "./hooksState";
import { SettingsPage } from "./SettingsPage";
import { answering, asked } from "./testCore";

const project: Project = {
  id: "p1",
  name: "free qr",
  repoPath: "/repos/free-qr",
  createdAtMs: 1,
  care: "default",
  workerLocation: "local",
  crewAgent: "devin",
  finishMode: "land",
  shareCards: false,
};

const view: SettingsView = {
  anthropicKey: null,
  projects: [project],
  sharedCards: [],
  rememberedCommands: [],
  projectChecks: [],
  secondTargets: [],
  ticketSettings: [],
  crewModels: [],
  notifyCards: true,
  stayAwake: true,
  notificationProblem: null,
  letComputersIn: false,
  insideWsl: false,
};

const at = new Date(2026, 11, 26, 9, 5).getTime();

function run(part: Partial<HookRun>): HookRun {
  return { id: "r1", task: "FQ-1", event: "card.waiting", tries: 1, createdAtMs: at, ...part };
}

function hook(id: string, name: string, part: Partial<Hook> = {}): Hook {
  return { id, name, kind: "teams", events: ["card.waiting"], enabled: true, createdAtMs: 1, runs: [], ...part };
}

type Args = AddHook & { hookId: string; on: boolean };

let kept: Hook[];
let refusal: string | null;
let container: HTMLElement;
let root: Root;

async function backend(command: string, input: Args) {
  switch (command) {
    case "settings":
      return view;
    case "hooks":
      return kept;
    case "checkAgents":
    case "directions":
    case "serviceKeys":
      return [];
  }
  if (refusal) {
    throw { message: refusal };
  }
  switch (command) {
    case "addHook": {
      const { name, kind } = input;
      kept = [...kept, hook("h9", name, { kind })];
      return { hookId: "h9", signingKey: kind === "webhook" ? "whsec_shown-once" : null, hooks: kept };
    }
    case "setHookEnabled":
      kept = kept.map((known) =>
        known.id === input.hookId ? { ...known, enabled: input.on, pausedReason: null } : known,
      );
      return kept;
    case "deleteHook":
      kept = kept.filter((known) => known.id !== input.hookId);
      return kept;
    default:
      throw new Error(`unexpected command ${command}`);
  }
}

function labelled<T extends HTMLElement>(label: string): T {
  const found = container.querySelector<T>(`[aria-label="${label}"]`);
  if (!found) {
    throw new Error(`nothing labelled ${label}`);
  }
  return found;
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
  const field = labelled<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>(label);
  const setValue = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")?.set;
  await act(async () => {
    setValue?.call(field, value);
    field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}

async function tick(event: string) {
  const label = [...container.querySelectorAll<HTMLElement>(".hook-event")].find((item) => item.textContent === event);
  await act(async () => label?.querySelector("input")?.click());
}

const titles = () => [...container.querySelectorAll(".hook-title")].map((title) => title.textContent);
const notes = () => [...container.querySelectorAll(".hook-note")].map((note) => note.textContent);

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  kept = [
    hook("h1", "Team channel", {
      projectId: "p1",
      enabled: false,
      pausedReason: "it failed 10 times in a row",
      runs: [
        run({ id: "r1", tries: 3, succeeded: false, detail: "the service answered 500", endedAtMs: at }),
        run({ id: "r2", tries: 1, nextTryAtMs: at, detail: "the service answered 503" }),
        run({ id: "r3", succeeded: true, endedAtMs: at }),
      ],
    }),
    hook("h2", "Get ticket", { kind: "beforeStart", events: [], command: ["/opt/ticket.sh", "--short"] }),
  ];
  refusal = null;
  invokeMock.mockReset();
  invokeMock.mockImplementation(answering(backend));
  listenMock.mockReset();
  listenMock.mockResolvedValue(() => {});
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root.render(<SettingsPage initialSection="general" onClose={() => {}} />));
  await click("Hooks");
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

describe("hooks in settings", () => {
  it("lists each hook with what it does, where and its last runs", () => {
    expect(container.textContent).toContain(hooksIntro);
    expect(titles()).toEqual(["Team channel", "Get ticket"]);
    expect(container.textContent).toContain("Teams message · free qr · A card needs you");
    expect(container.textContent).toContain("Before-start script · All projects");
    expect(container.textContent).toContain("/opt/ticket.sh --short");
    const runs = [...labelled("Last runs of Team channel").children].map((line) => line.textContent);
    expect(runs).toEqual([
      "FQ-1, a card needs you. Failed 2026-12-26 09:05 after 3 tries: the service answered 500",
      "FQ-1, a card needs you. Tries again 2026-12-26 09:05: the service answered 503",
      "FQ-1, a card needs you. Sent 2026-12-26 09:05",
    ]);
  });

  it("says why a hook is paused and turns it on again", async () => {
    expect(notes()).toEqual(["Paused, because it failed 10 times in a row. Fix the cause, then turn it on again."]);
    await click("Team channel hook");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("setHookEnabled", { hookId: "h1", on: true }));
    expect(notes()).toEqual([]);
    expect(button("Team channel hook").getAttribute("aria-checked")).toBe("true");
  });

  it("adds a webhook from a hidden field and shows its signing key once", async () => {
    expect(labelled<HTMLInputElement>("New hook address").type).toBe("password");
    expect(button("Add").disabled).toBe(true);
    await fill("New hook name", "My service");
    await fill("New hook address", "https://hooks.example.test/top-secret");
    await fill("New hook project", "p1");
    await tick("A task finishes");
    await click("Add");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("addHook", {
        kind: "webhook",
        name: "My service",
        projectId: "p1",
        events: ["card.waiting", "task.finished"],
        address: "https://hooks.example.test/top-secret",
        command: null,
      }));
    expect(titles()).toContain("My service");
    expect(container.querySelector(".hook-key-value")?.textContent).toBe("whsec_shown-once");
    expect(labelled<HTMLInputElement>("New hook address").value).toBe("");
    expect(container.innerHTML).not.toContain("top-secret");
    await click("Done");
    expect(container.innerHTML).not.toContain("whsec_shown-once");
  });

  it("adds a before-start script with one option on each line and no events", async () => {
    await fill("New hook kind", "beforeStart");
    expect(container.querySelector(".hook-events")).toBeNull();
    await fill("New hook name", "Ticket");
    await fill("New hook program", "/opt/get ticket.sh");
    await fill("New hook options", "--id\nfour words in one\n\n");
    await click("Add");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("addHook", {
        kind: "beforeStart",
        name: "Ticket",
        projectId: null,
        events: [],
        address: null,
        command: ["/opt/get ticket.sh", "--id", "four words in one"],
      }));
    expect(container.querySelector(".hook-key")).toBeNull();
  });

  it("needs an event, and keeps what was typed when a hook is refused", async () => {
    await fill("New hook name", "My service");
    await fill("New hook address", "http://example.test");
    await tick("A card needs you");
    expect(button("Add").disabled).toBe(true);
    await tick("A card needs you");
    refusal = "the address must start with https";
    await click("Add");
    expect(container.querySelector(".settings-error")?.textContent).toBe(refusal);
    expect(labelled<HTMLInputElement>("New hook name").value).toBe("My service");
  });

  it("deletes only after a second press", async () => {
    await click("Delete Get ticket");
    await click("Keep");
    expect(titles()).toHaveLength(2);
    await click("Delete Get ticket");
    await act(async () => container.querySelector<HTMLButtonElement>(".btn.danger")?.click());
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("deleteHook", { hookId: "h2" }));
    expect(titles()).toEqual(["Team channel"]);
  });

  it("is found by the settings search", async () => {
    await fill("Find a setting", "ticket.sh");
    expect(titles()).toEqual(["Get ticket"]);
    await fill("Find a setting", "slack");
    expect(labelled("New hook")).toBeTruthy();
  });
});
