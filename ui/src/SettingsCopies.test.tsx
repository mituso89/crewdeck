// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ComputerConnection, ComputerCopy, ComputerView, CopiesView, TakenOver, TakenOverProject } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { ComputersSection } from "./SettingsComputers";
import { answering, asked } from "./testCore";
import { useComputers } from "./useComputers";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const at = (clock: string) => {
  const [hours, minutes] = clock.split(":").map(Number);
  return new Date().setHours(hours ?? 0, minutes ?? 0, 0, 0);
};
const connected: ComputerConnection = {
  kind: "connected",
  about: { version: "0.7.0", agents: [], freeDiskBytes: null, missing: [] },
  publicHost: null,
};
const away: Extract<ComputerConnection, { kind: "notConnected" }> = {
  kind: "notConnected",
  problem: { message: "mac-mini cannot be reached.", command: null, update: null, versionsDiffer: false, stillRuns: false },
  tryingAgain: true,
  publicHost: null,
};
const project: TakenOverProject = {
  id: "p1",
  name: "harbor",
  wasAt: "/home/tester/harbor",
  origin: "https://example.test/harbor.git",
  folder: null,
  openTasks: 2,
  tried: null,
  problems: [],
};
const report: TakenOver = {
  number: 1,
  by: "laptop",
  heardAtMs: at("15:00"),
  copiedAtMs: at("14:05"),
  stopped: false,
  folder: "/data/set-aside/1",
  missed: [{ atMs: at("14:07"), kind: "commits", taskKey: "HA-3", text: "Newer commits in Add a flag" }],
  moreMissed: 0,
};

let list: ComputerView[];
let copies: CopiesView;
let folder: string | null;
let offReason: string | null;
let container: HTMLElement;
let root: Root;

function takenOver(change: Partial<Extract<ComputerCopy, { kind: "takenOver" }>> = {}): ComputerCopy {
  return { kind: "takenOver", copiedAtMs: at("14:05"), projects: [project], working: false, told: false, there: null, heldMessages: [], ...change };
}

function backend(command: string) {
  switch (command) {
    case "computer_suggestions":
      return [];
    case "choose_project_folder":
      return folder;
    case "copies":
      return copies;
    case "forgetCopy":
      copies = { holders: [] };
      return copies;
    case "closeTakenOver":
      copies = { ...copies, takenOver: null };
      return copies;
    default:
      return list;
  }
}

function Section() {
  return <ComputersSection view={{ letComputersIn: false }} offReason={offReason} onSwitch={() => undefined} actions={useComputers()} />;
}

function button(name: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll("button")].find(
    (item) => item.getAttribute("aria-label") === name || item.textContent === name,
  );
}

async function click(name: string) {
  const found = button(name);
  if (!found) {
    throw new Error(`no button ${name}`);
  }
  await act(async () => found.click());
}

async function render(copy: ComputerCopy, connection = connected) {
  list = [{ id: "c1", name: "mac-mini", address: "mac-mini", connection, copy }];
  await act(async () => root.render(<Section />));
}

const text = () => container.textContent ?? "";

beforeEach(() => {
  copies = { holders: [] };
  folder = "/work/harbor";
  offReason = null;
  invokeMock.mockImplementation(answering(backend));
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
});

describe("a live copy of another computer", () => {
  it("can only be switched off and not taken over while remote access is off", async () => {
    offReason = "remote access is turned off on this computer by a policy";
    for (const stillRuns of [false, true]) {
      await render({ kind: "from", copiedAtMs: at("14:05"), leftOut: [] }, { ...away, problem: { ...away.problem, stillRuns } });
      expect(text()).toContain("Copy from 14:05");
      expect(text()).not.toContain("still runs");
      expect(button("Take over mac-mini")).toBeUndefined();
      act(() => root.unmount());
      root = createRoot(container);
    }
    await render({ kind: "from", copiedAtMs: at("14:05"), leftOut: [] }, away);
    await click("Keep a live copy here: mac-mini");
    expect(invokeMock).toHaveBeenLastCalledWith("set_computer_copy", { computerId: "c1", on: false });
    act(() => root.unmount());
    root = createRoot(container);
    await render({ kind: "off" }, away);
    expect(button("Keep a live copy here: mac-mini")?.disabled).toBe(true);
  });

  it("is off until it is switched on for that computer", async () => {
    await render({ kind: "off" });
    expect(text()).not.toContain("Copy in sync");
    await click("Keep a live copy here: mac-mini");
    expect(invokeMock).toHaveBeenLastCalledWith("set_computer_copy", { computerId: "c1", on: true });
  });

  it("says that it is in sync, or from when it is", async () => {
    await render({ kind: "inSync", copiedAtMs: at("14:05"), leftOut: [] });
    expect(text()).toContain("Copy in sync");
    await act(async () => root.render(null));
    await render({ kind: "from", copiedAtMs: at("14:05"), problem: null, leftOut: [] }, away);
    expect(text()).toContain("Copy from 14:05");
  });

  it("names the problem and the commits that are not in it", async () => {
    const left = "The commits of HA-3 are not in the copy, because they hold .env";
    await render({ kind: "from", copiedAtMs: at("14:05"), problem: "the disk is full", leftOut: [left] });
    expect(text()).toContain("The copy could not be updated: the disk is full");
    expect(text()).toContain(left);
  });

  it("offers the take over only while the computer is out of reach, and asks first", async () => {
    await render({ kind: "from", copiedAtMs: at("14:05"), problem: null, leftOut: [] });
    expect(button("Take over mac-mini")).toBeUndefined();
    await act(async () => root.render(null));
    await render({ kind: "from", copiedAtMs: at("14:05"), problem: null, leftOut: [] }, away);
    await click("Take over mac-mini");
    expect(text()).toContain("When mac-mini hears of this, it stops.");
    expect(invokeMock).not.toHaveBeenCalledWith("take_over_computer", expect.anything());
    await click("Take over");
    expect(invokeMock).toHaveBeenLastCalledWith("take_over_computer", { computerId: "c1" });
  });

  it("offers no take over while the last answer shows that crewdeck still runs there", async () => {
    const copy: ComputerCopy = { kind: "from", copiedAtMs: at("14:05"), problem: null, leftOut: [] };
    const message = "crewdeck on mac-mini does not let other computers in.";
    const turnedOff: ComputerConnection = { ...away, problem: { ...away.problem, message, stillRuns: true } };
    await render(copy, turnedOff);
    expect(text()).toContain(message);
    expect(text()).toContain("crewdeck still runs on mac-mini, so its work cannot be taken over now.");
    expect(button("Take over mac-mini")).toBeUndefined();
    await act(async () => root.render(null));
    await render(copy, away);
    expect(text()).not.toContain("still runs");
    expect(button("Take over mac-mini")).toBeDefined();
  });
});

describe("work that was taken over", () => {
  it("lets the user choose the folder of each project or clone it", async () => {
    await render(takenOver());
    expect(text()).toContain("Needs a folder");
    expect(text()).toContain("2 unfinished tasks");
    expect(text()).toContain("has not heard of this yet");
    await click("Choose the folder of harbor");
    const chosen = { computerId: "c1", projectId: "p1", folder: "/work/harbor", leaveOut: false };
    expect(invokeMock).toHaveBeenLastCalledWith("set_taken_over_folder", chosen);
    await click("Clone harbor");
    expect(invokeMock).toHaveBeenLastCalledWith("clone_taken_over_project", { computerId: "c1", projectId: "p1", into: "/work/harbor" });
    invokeMock.mockClear();
    folder = null;
    await click("Choose the folder of harbor");
    expect(invokeMock).toHaveBeenCalledTimes(1);
  });

  it("names the tasks that do not fit and goes on without them only when asked", async () => {
    const problem = "HA-3: this folder does not have the commits";
    await render(takenOver({ projects: [{ ...project, origin: null, tried: "/work/other", problems: [problem] }] }));
    expect(text()).toContain(problem);
    expect(button("Clone harbor")).toBeUndefined();
    await click("Use this folder without them");
    const chosen = { computerId: "c1", projectId: "p1", folder: "/work/other", leaveOut: true };
    expect(invokeMock).toHaveBeenLastCalledWith("set_taken_over_folder", chosen);
  });

  it("shows what never reached this computer when the old one was heard", async () => {
    await render(takenOver({ working: true, told: true, there: report, projects: [{ ...project, folder: "/work/harbor" }] }));
    expect(text()).toContain("Works here now");
    expect(text()).toContain("mac-mini knows and has stopped.");
    expect(text()).toContain("1 thing never reached the copy");
    expect(text()).toContain("14:07 HA-3 Newer commits in Add a flag");
    expect(button("Choose the folder of harbor")).toBeUndefined();
  });

  it("names the messages that the old computer still held until it was heard", async () => {
    const held = { atMs: at("14:01"), kind: "message" as const, taskKey: null, text: "Still waited for studio: fix ticket 4312" };
    await render(takenOver({ heldMessages: [held] }));
    expect(text()).toContain("1 message never arrived");
    expect(text()).toContain("14:01 Message Still waited for studio: fix ticket 4312");
    expect(text()).toContain("Nothing sends it now.");
    await click("Remove mac-mini");
    expect(text()).not.toContain("never arrived");
    await click("Keep");
    await act(async () => root.render(null));
    await render(takenOver({ heldMessages: [held, { ...held, text: "Still waited for studio: log.txt" }] }));
    expect(text()).toContain("2 messages never arrived");
    await act(async () => root.render(null));
    await render(takenOver({ told: true, there: report }));
    expect(text()).not.toContain("never arrived");
    expect(text()).toContain("1 thing never reached the copy");
  });

  it("says why the old computer could not be told until it was told", async () => {
    const why = "crewdeck 0.7.0 on mac-mini and crewdeck 0.8.0 here cannot talk to each other.";
    await render(takenOver({ notToldBecause: why }));
    expect(text()).toContain(`crewdeck keeps trying to tell it. The last try failed: ${why}`);
    await act(async () => root.render(null));
    await render(takenOver({ told: true }));
    expect(text()).not.toContain("The last try failed");
  });

  it("shows only why it could not be opened, without anything to press", async () => {
    const why = "The work that was taken over could not be opened: the disk is full; start crewdeck again to try once more.";
    const address = "taken-over:c1";
    const connection: ComputerConnection = { ...away, problem: { ...away.problem, message: why }, tryingAgain: false };
    list = [{ id: "c1", name: "mac-mini (taken over)", address, connection, copy: takenOver({ projects: [], notOpenedBecause: why }) }];
    await act(async () => root.render(<Section />));
    const row = [...container.querySelectorAll(".settings-row")].find((item) => item.textContent?.includes("mac-mini (taken over)"));
    expect(row?.textContent).toContain("Not opened");
    expect(row?.textContent).toContain(why);
    expect(row?.textContent).not.toContain(address);
    expect(row?.querySelectorAll("button, input")).toHaveLength(0);
  });

  it("asks to look at the task folders when the list is empty, on both computers", async () => {
    const look = "Look at the task folders there before you delete them.";
    const nothing = { ...report, missed: [] };
    await render(takenOver({ working: true, told: true, there: nothing }));
    expect(text()).toContain(look);
    await act(async () => root.render(null));
    copies = { holders: [], takenOver: nothing };
    await render({ kind: "off" });
    expect(text()).toContain(look);
  });

  it("does not say that the old crewdeck is gone when it stopped without a list", async () => {
    await render(takenOver({ working: true, told: true, there: null }));
    expect(text()).toContain("mac-mini knows and has stopped.");
    expect(text()).not.toContain("never reached the copy");
  });

  it.each([false, true])("warns before it removes work the old computer has not heard of (told: %s)", async (told) => {
    await render(takenOver({ told }));
    await click("Remove mac-mini");
    expect(text()).toContain("The project folders stay.");
    expect(text().includes("mac-mini has not heard of the take over yet")).toBe(!told);
  });
});

describe("copies of this computer", () => {
  it("says why nothing leaves, and forgets a copy only after a warning", async () => {
    copies = { holders: [{ deviceId: "d1", name: "laptop", copiedAtMs: at("14:05"), heard: false }], nothingLeaves: "laptop keeps a copy" };
    await render({ kind: "off" });
    expect(text()).toContain("laptop keeps a copy.");
    expect(text()).toContain("Copy from 14:05, not heard since crewdeck started here");
    await click("Forget the copy on laptop");
    expect(text()).toContain("only when laptop is gone for good");
    await click("Forget");
    expect(invokeMock).toHaveBeenCalledWith(...asked("forgetCopy", { deviceId: "d1" }));
    expect(text()).not.toContain("laptop keeps a copy.");
  });

  it("says what to finish before the next start only when this computer took over work itself", async () => {
    const earlierWork = "Finish the work of box (taken over) before you start crewdeck again here";
    const stopped = { ...report, stopped: true, folder: null };
    copies = { holders: [], takenOver: stopped, earlierWork };
    await render({ kind: "off" });
    expect(text()).toContain(`What is here now is kept aside. ${earlierWork}.`);
    await act(async () => root.render(null));
    copies = { holders: [], takenOver: stopped, earlierWork: null };
    await render({ kind: "off" });
    expect(text()).toContain("What is here now is kept aside.");
    expect(text()).not.toContain("Finish the work");
  });

  it("shows who took over and what never arrived until it is closed", async () => {
    copies = { holders: [], takenOver: report };
    await render({ kind: "off" });
    expect(text()).toContain("laptop took over the work of this computer");
    expect(text()).toContain("/data/set-aside/1");
    await click("Close");
    expect(text()).not.toContain("took over the work");
  });
});
