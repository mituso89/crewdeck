// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ServiceKey, SettingsView } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { SettingsPage } from "./SettingsPage";
import { keysInMemoryNote, serviceKeysIntro } from "./settingsState";

const view: SettingsView = {
  anthropicKey: null,
  projects: [],
  sharedCards: [],
  rememberedCommands: [],
  projectChecks: [],
  crewModels: [],
  notifyCards: true,
  stayAwake: true,
  notificationProblem: null,
  insideWsl: false,
  keysInMemory: false,
};

const saved = new Date(2026, 11, 26, 9, 5).getTime();

interface Args {
  input: { service: string; name: string; serviceKeyId: string; value: string };
  serviceKeyId: string;
}

let kept: ServiceKey[];
let keysInMemory: boolean;
let refusal: string | null;
let container: HTMLElement;
let root: Root;

function serviceKey(id: string, name: string, onlyInMemory: string | null = null): ServiceKey {
  return { id, service: "Azure DevOps", name, createdAtMs: 1, updatedAtMs: saved, onlyInMemory };
}

async function backend(command: string, args: Args) {
  if (command === "settings") {
    return { ...view, keysInMemory };
  }
  if (command === "check_agents" || command === "directions") {
    return [];
  }
  if (command === "service_keys") {
    return kept;
  }
  if (refusal) {
    throw { message: refusal };
  }
  switch (command) {
    case "add_service_key":
      kept = [...kept, { ...serviceKey("k9", args.input.name), service: args.input.service }];
      return kept;
    case "replace_service_key":
      kept = kept.map((key) => (key.id === args.input.serviceKeyId ? { ...key, onlyInMemory: null } : key));
      return kept;
    case "delete_service_key":
      kept = kept.filter((key) => key.id !== args.serviceKeyId);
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

function field(label: string): HTMLInputElement {
  const found = container.querySelector<HTMLInputElement>(`[aria-label="${label}"]`);
  if (!found) {
    throw new Error(`no field ${label}`);
  }
  return found;
}

const click = (name: string) => act(async () => button(name).click());

async function fill(label: string, value: string) {
  const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  await act(async () => {
    setValue?.call(field(label), value);
    field(label).dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function fillNewKey() {
  await fill("New key service", "Jira");
  await fill("New key name", "Work");
  await fill("New key value", "top-secret");
}

const titles = () => [...container.querySelectorAll(".service-key-title")].map((title) => title.textContent);

function holdCommand(held: string) {
  let release = () => {};
  const released = new Promise<void>((resolve) => {
    release = resolve;
  });
  invokeMock.mockImplementation(async (command: string, args: Args) => {
    if (command === held) {
      await released;
    }
    return backend(command, args);
  });
  return () => act(async () => release());
}

const reads = () => invokeMock.mock.calls.filter(([command]) => command === "service_keys").length;

async function storeChanged() {
  const before = reads();
  await act(async () => {
    for (const [event, handler] of listenMock.mock.calls) {
      if (event === "store-changed") {
        handler({ payload: { version: 1 } });
      }
    }
  });
  expect(reads()).toBe(before + 1);
}

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  kept = [serviceKey("k1", "Outreach"), serviceKey("k2", "Personal", "no secret service")];
  refusal = null;
  keysInMemory = false;
  invokeMock.mockReset();
  invokeMock.mockImplementation(backend);
  listenMock.mockReset();
  listenMock.mockResolvedValue(() => {});
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root.render(<SettingsPage initialSection="general" onClose={() => {}} />));
  await click("Service keys");
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

describe("service keys in settings", () => {
  it("lists each key with its service, name and date under the intro", () => {
    expect(titles()).toEqual(["Azure DevOps, Outreach", "Azure DevOps, Personal"]);
    expect(container.textContent).toContain("Saved 2026-12-26 09:05");
    expect(container.textContent).toContain(serviceKeysIntro);
  });

  it("says plainly when a key lasts only until crewdeck quits, and why", () => {
    const notes = [...container.querySelectorAll(".service-key-note")].map((note) => note.textContent);
    expect(notes).toHaveLength(1);
    expect(notes[0]).toContain("Kept only until crewdeck quits");
    expect(notes[0]).toContain("no secret service");
    expect(container.textContent).toContain("Added 2026-12-26 09:05");
  });

  it("says in Service keys and Code hosts that a test keeps keys in memory, and only then", async () => {
    expect(container.textContent).not.toContain(keysInMemoryNote);
    keysInMemory = true;
    act(() => root.unmount());
    root = createRoot(container);
    await act(async () => root.render(<SettingsPage initialSection="serviceKeys" onClose={() => {}} />));
    expect(container.textContent).toContain(keysInMemoryNote);
    await click("Code hosts");
    expect(container.textContent).toContain(keysInMemoryNote);
    await click("Hooks");
    expect(container.textContent).not.toContain(keysInMemoryNote);
  });

  it("adds a key from a hidden field and clears the form", async () => {
    expect(field("New key value").type).toBe("password");
    expect(button("Save").disabled).toBe(true);
    await fillNewKey();
    await click("Save");
    expect(invokeMock).toHaveBeenLastCalledWith("add_service_key", {
      input: { service: "Jira", name: "Work", value: "top-secret" },
    });
    expect(titles()).toContain("Jira, Work");
    for (const label of ["New key service", "New key name", "New key value"]) {
      expect(field(label).value).toBe("");
    }
    expect(container.innerHTML).not.toContain("top-secret");
  });

  it("lists a new key when the store changed while it was being saved", async () => {
    const release = holdCommand("add_service_key");
    await fillNewKey();
    await click("Save");
    await storeChanged();
    expect(titles()).not.toContain("Jira, Work");
    await release();
    expect(titles()).toContain("Jira, Work");
  });

  it("drops the note about quitting when the store changed while the key was being replaced", async () => {
    const release = holdCommand("replace_service_key");
    await click("Replace Azure DevOps, Personal");
    const label = "New key for Azure DevOps, Personal";
    await fill(label, "new-secret");
    await act(async () => field(label).closest("form")?.requestSubmit());
    await storeChanged();
    expect(container.querySelector(".service-key-note")).not.toBeNull();
    await release();
    expect(container.querySelector(".service-key-note")).toBeNull();
  });

  it("shows why a key was refused and keeps what was typed", async () => {
    refusal = "there is already a key named Work for Jira";
    await fillNewKey();
    await click("Save");
    expect(container.querySelector(".settings-error")?.textContent).toBe(refusal);
    expect(field("New key name").value).toBe("Work");
  });

  it("replaces the value of a key without showing the old one", async () => {
    await click("Replace Azure DevOps, Personal");
    const label = "New key for Azure DevOps, Personal";
    expect(field(label).type).toBe("password");
    expect(field(label).value).toBe("");
    expect(document.activeElement).toBe(field(label));
    await fill(label, "new-secret");
    await act(async () => field(label).closest("form")?.requestSubmit());
    expect(invokeMock).toHaveBeenLastCalledWith("replace_service_key", {
      input: { serviceKeyId: "k2", value: "new-secret" },
    });
    expect(container.querySelector(`[aria-label="${label}"]`)).toBeNull();
    expect(container.querySelector(".service-key-note")).toBeNull();
  });

  it("deletes only after a second press", async () => {
    await click("Delete Azure DevOps, Outreach");
    await click("Keep");
    expect(titles()).toHaveLength(2);
    await click("Delete Azure DevOps, Outreach");
    await act(async () => container.querySelector<HTMLButtonElement>(".btn.danger")?.click());
    expect(invokeMock).toHaveBeenLastCalledWith("delete_service_key", { serviceKeyId: "k1" });
    expect(titles()).toEqual(["Azure DevOps, Personal"]);
  });

  it("is found by the settings search", async () => {
    await fill("Find a setting", "outreach");
    expect(titles()).toEqual(["Azure DevOps, Outreach"]);
    await fill("Find a setting", "secret");
    expect(field("New key service")).toBeTruthy();
  });
});
