// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { UpdateStep, UpdateView } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { UpdatesRow } from "./SettingsUpdates";

let container: HTMLElement;
let root: Root;

function view(step: UpdateStep, block: UpdateView["block"] = null): UpdateView {
  return { version: "0.2.0", block, step };
}

async function open(answers: Record<string, UpdateView>) {
  invokeMock.mockImplementation(async (command: string) => answers[command]);
  await act(async () => root.render(<UpdatesRow />));
}

async function announce(step: UpdateStep) {
  const [, handler] = listenMock.mock.calls.filter(([name]) => name === "update-changed").at(-1) ?? [];
  await act(async () => handler({ payload: view(step) }));
}

const button = () => container.querySelector("button");
const statuses = () => [...container.querySelectorAll(".settings-status")].map((line) => line.textContent);
const commands = () => invokeMock.mock.calls.map(([command]) => command);

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  invokeMock.mockReset();
  listenMock.mockReset();
  listenMock.mockResolvedValue(() => {});
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

describe("the version row", () => {
  it("shows the version and checks only after a click", async () => {
    await open({ update_view: view({ kind: "idle" }), check_for_update: view({ kind: "upToDate" }) });
    expect(statuses()).toEqual(["crewdeck 0.2.0 is installed."]);
    expect(commands()).toEqual(["update_view"]);

    await act(async () => button()?.click());
    expect(commands()).toEqual(["update_view", "check_for_update"]);
    expect(statuses()).toEqual(["crewdeck 0.2.0 is installed. There is no newer version."]);
  });

  it("installs only after a second click that says what happens to running agents", async () => {
    await open({
      update_view: view({ kind: "idle" }),
      check_for_update: view({ kind: "available", version: "0.3.0" }),
      install_update: view({ kind: "installing", version: "0.3.0" }),
    });
    await act(async () => button()?.click());
    expect(statuses()).toEqual([
      "crewdeck 0.3.0 is available. You have 0.2.0.",
      "crewdeck downloads the update, closes and opens again. Running agents stop and go on after the restart; a review that is running has to start again.",
    ]);
    expect(button()?.textContent).toBe("Update and restart");
    expect(commands()).not.toContain("install_update");

    await act(async () => button()?.click());
    expect(commands()).toEqual(["update_view", "check_for_update", "install_update"]);
  });

  it("follows the download and cannot be pressed meanwhile", async () => {
    await open({ update_view: view({ kind: "available", version: "0.3.0" }) });
    await announce({ kind: "downloading", version: "0.3.0", percent: null });
    expect(statuses()).toEqual(["Downloading crewdeck 0.3.0..."]);
    await announce({ kind: "downloading", version: "0.3.0", percent: 42 });
    expect(statuses()).toEqual(["Downloading crewdeck 0.3.0: 42%"]);
    expect(button()?.disabled).toBe(true);
    await announce({ kind: "installing", version: "0.3.0" });
    expect(statuses()).toEqual(["Installing crewdeck 0.3.0. crewdeck closes and opens again."]);
    expect(button()?.disabled).toBe(true);
  });

  it("shows why an update failed and offers the check again", async () => {
    await open({ update_view: view({ kind: "failed", message: "The download did not finish." }) });
    expect(container.querySelector(".settings-error")?.textContent).toBe("The download did not finish.");
    expect(button()?.textContent).toBe("Check for updates");
    expect(button()?.disabled).toBe(false);
  });

  it("keeps a newer announcement over an older answer", async () => {
    let answer: (view: UpdateView) => void = () => {};
    invokeMock.mockImplementation(() => new Promise<UpdateView>((resolve) => (answer = resolve)));
    await act(async () => root.render(<UpdatesRow />));
    await announce({ kind: "downloading", version: "0.3.0", percent: 7 });
    await act(async () => answer(view({ kind: "idle" })));
    expect(statuses()).toEqual(["Downloading crewdeck 0.3.0: 7%"]);
  });

  it.each([
    [
      "debianPackage",
      "The Debian package cannot update itself. Download the newest .deb from github.com/mituso89/crewdeck/releases and install it with apt.",
    ],
    [
      "unpackedAppImage",
      "An unpacked AppImage cannot update itself. Start the .AppImage file, or download the newest one from github.com/mituso89/crewdeck/releases.",
    ],
    ["notInstalled", "This copy was not installed from a crewdeck package, so it cannot update itself."],
  ] as const)("offers no check for %s and says why", async (block, note) => {
    await open({ update_view: view({ kind: "idle" }, block) });
    expect(button()).toBeNull();
    expect(statuses()).toEqual(["crewdeck 0.2.0 is installed.", note]);
  });
});
