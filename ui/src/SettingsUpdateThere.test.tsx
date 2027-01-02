// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AddedComputer, ComputerProblem, ComputerView, UpdatedComputer } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { ComputersSection } from "./SettingsComputers";
import { answering } from "./testCore";
import { useComputers } from "./useComputers";

const older: ComputerProblem = {
  message: "crewdeck 0.7.0 on mac-mini and crewdeck 0.8.0 here cannot talk to each other. Update crewdeck on mac-mini.",
  command: null,
  update: { kind: "button" },
  versionsDiffer: true,
  stillRuns: true,
};
const notRunning: ComputerProblem = {
  message: "crewdeck is not running on mac-mini.",
  command: null,
  update: null,
  versionsDiffer: false,
  stillRuns: false,
};
const byCommand: ComputerProblem = {
  ...older,
  update: { kind: "command", command: "curl -fLO crewdeck-cli.tar.gz", startAgain: true },
};

let list: ComputerView[];
let added: AddedComputer;
let finish: (updated: UpdatedComputer) => void;
let container: HTMLElement;
let root: Root;

function row(problem: ComputerProblem): ComputerView {
  return {
    id: "mini",
    name: "mac-mini",
    address: "me@mac-mini",
    connection: { kind: "notConnected", problem, tryingAgain: true, publicHost: null },
    copy: { kind: "off" },
  };
}

function Section() {
  return <ComputersSection view={{ letComputersIn: false }} offReason={null} onSwitch={() => undefined} actions={useComputers()} />;
}

const text = () => container.textContent ?? "";
const update = () => container.querySelector<HTMLButtonElement>('button[aria-label^="Update crewdeck on"]');
const pressed = () => invokeMock.mock.calls.filter(([name]) => name === "update_computer");

async function render(computers: ComputerView[]) {
  list = computers;
  await act(async () => root.render(<Section />));
}

async function change(computers: ComputerView[]) {
  list = computers;
  const [, changed] = listenMock.mock.calls.find(([name]) => name === "computers-changed") ?? [];
  await act(async () => changed({}));
}

beforeEach(() => {
  invokeMock.mockImplementation(answering(async (name: string) => {
    switch (name) {
      case "computer_suggestions":
        return ["mac-mini"];
      case "add_computer":
        return added;
      case "update_computer":
        return new Promise<UpdatedComputer>((resolve) => {
          finish = resolve;
        });
      case "copies":
        return { holders: [] };
      default:
        return list;
    }
  }));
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

describe("a computer with an older crewdeck", () => {
  it("is updated by one press, also while the app there starts again", async () => {
    await render([row(older)]);
    expect(text()).toContain(older.message);
    expect(pressed()).toHaveLength(0);
    await act(async () => update()?.click());
    expect(invokeMock).toHaveBeenCalledWith("update_computer", { input: { address: "me@mac-mini" } });
    expect(update()?.disabled).toBe(true);
    expect(text()).toContain("Updating there...");

    await change([row(notRunning)]);
    expect(text()).toContain("Updating there...");
    await act(async () => finish({ kind: "restarts", version: "0.8.0" }));
    expect(text()).toContain("crewdeck on mac-mini closed to install version 0.8.0 and opens again.");
    expect(update()).toBeNull();
  });

  it.each([
    ["the same button", older],
    ["a command", byCommand],
    ["this computer as the one to update", { ...older, message: "Update crewdeck on this computer.", update: null }],
  ])("shows %s when the versions still differ after the restart", async (_, next) => {
    const closed = "closed to install version 0.8.0";
    await render([row(older)]);
    await act(async () => update()?.click());
    await act(async () => finish({ kind: "restarts", version: "0.8.0" }));
    await change([row(older)]);
    expect(text()).toContain(closed);
    await change([{ ...row(older), connection: { kind: "connecting" } }]);
    expect(text()).toContain(closed);
    await change([row(notRunning)]);
    expect(text()).toContain(closed);

    await change([row(next)]);
    expect(text()).not.toContain(closed);
    expect(text()).toContain(next.message);
    expect(update() !== null).toBe(next.update?.kind === "button");
    expect(container.querySelector(".command-pill") !== null).toBe(next.update?.kind === "command");
  });

  it("says why it was not updated and can be pressed again", async () => {
    await render([row(older)]);
    await act(async () => update()?.click());
    const problem = { ...older, message: "crewdeck on mac-mini was not updated. The disk is full." };
    await act(async () => finish({ kind: "notUpdated", problem }));
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(problem.message);
    await act(async () => update()?.click());
    expect(pressed()).toHaveLength(2);
  });

  it("shows the command of a press whose sign-in was refused, and only once", async () => {
    const refused: ComputerProblem = {
      message: "mac-mini refused the sign-in. Run the command below in a terminal.",
      command: "ssh mac-mini",
      update: null,
      versionsDiffer: false,
      stillRuns: false,
    };
    const shown = () => [
      text().split(refused.message).length - 1,
      [...container.querySelectorAll(".command-pill")].map((pill) => pill.textContent),
    ];
    await render([row(older)]);
    await act(async () => update()?.click());
    await act(async () => finish({ kind: "notUpdated", problem: refused }));
    expect(shown()).toEqual([1, ["ssh mac-mini"]]);
    await change([row(refused)]);
    expect(shown()).toEqual([1, ["ssh mac-mini"]]);
  });

  it("shows the command to run there when only the CLI runs there", async () => {
    await render([row(byCommand)]);
    expect(update()).toBeNull();
    expect(text()).toContain("Run this in a terminal on mac-mini:");
    expect(container.querySelector(".command-pill")?.textContent).toBe("curl -fLO crewdeck-cli.tar.gz");
    expect(text()).toContain("Then stop crewdeck there and start it again.");
    await change([row({ ...byCommand, update: { kind: "command", command: "x", startAgain: false } })]);
    expect(text()).not.toContain("start it again");
  });

  it("is updated and not taken over while a copy of it is kept", async () => {
    await render([{ ...row(older), copy: { kind: "from", copiedAtMs: Date.now(), problem: null, leftOut: [] } }]);
    expect(container.querySelector('button[aria-label="Take over mac-mini"]')).toBeNull();
    expect(text()).toContain("crewdeck still runs on mac-mini, so its work cannot be taken over now.");
    await act(async () => update()?.click());
    expect(pressed()).toHaveLength(1);
  });

  it("offers nothing when this computer is the older one", async () => {
    await render([row({ ...older, message: "Update crewdeck on this computer, under Settings > General.", update: null })]);
    expect(text()).toContain("Update crewdeck on this computer");
    expect(update()).toBeNull();
    expect(container.querySelector(".command-pill")).toBeNull();
  });

  it("can be updated before it is added", async () => {
    added = { kind: "notAdded", problem: older, publicHost: null };
    await render([]);
    const name = [...container.querySelectorAll("button")].find((item) => item.textContent === "mac-mini");
    await act(async () => name?.click());
    await act(async () => container.querySelector("form")?.requestSubmit());
    await act(async () => update()?.click());
    expect(invokeMock).toHaveBeenCalledWith("update_computer", { input: { address: "mac-mini" } });
    await act(async () => finish({ kind: "fits" }));
    expect(text()).toContain("crewdeck on mac-mini fits this one now. Press Add again in a minute.");
  });
});
