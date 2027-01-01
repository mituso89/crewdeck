// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { ComputersSection } from "./SettingsComputers";
import { useComputers } from "./useComputers";

const mini = {
  id: "mini",
  name: "mac-mini",
  address: "mac-mini",
  connection: {
    kind: "notConnected",
    problem: { message: "crewdeck does not connect to mac-mini.", command: null, update: null, versionsDiffer: false },
    tryingAgain: false,
    publicHost: null,
  },
};

let problem: string | null;
let container: HTMLElement;
let root: Root;

function Section() {
  return <ComputersSection view={{ letComputersIn: true }} onSwitch={() => undefined} actions={useComputers()} />;
}

const text = () => container.textContent ?? "";
const letIn = () => container.querySelector('[role="switch"]');
const form = () => container.querySelector("form");

beforeEach(() => {
  invokeMock.mockImplementation(async (name: string) => {
    switch (name) {
      case "remote_access_problem":
        return problem;
      case "computers":
        return [mini];
      default:
        return [];
    }
  });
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

it("says why remote access is off and offers nothing that cannot work", async () => {
  problem = "remote access is turned off on this computer by /etc/crewdeck/policy.json; only an administrator can change that";
  await act(async () => root.render(<Section />));
  expect(text()).toContain("Remote access is off");
  expect(text()).toContain(
    "Remote access is turned off on this computer by /etc/crewdeck/policy.json; only an administrator can change that.",
  );
  expect(letIn()).toBeNull();
  expect(form()).toBeNull();
  expect(container.querySelector('button[aria-label="Remove mac-mini"]')).not.toBeNull();
});

it("follows the policy when the window comes to the front again", async () => {
  problem = "remote access is off";
  await act(async () => root.render(<Section />));
  expect(letIn()).toBeNull();
  problem = null;
  await act(async () => window.dispatchEvent(new Event("focus")));
  expect(text()).not.toContain("Remote access is off");
  expect(letIn()?.getAttribute("aria-checked")).toBe("true");
  expect(form()).not.toBeNull();
});
