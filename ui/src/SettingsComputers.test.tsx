// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AddedComputer, ComputerConnection, ComputerCopy, ComputerView } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { diskText, matchingNames } from "./computers";
import { ComputersSection } from "./SettingsComputers";
import { answering } from "./testCore";
import { useComputers } from "./useComputers";

const connected: ComputerConnection = {
  kind: "connected",
  about: {
    version: "0.7.0",
    agents: [
      { agent: "devin", status: "signedIn" },
      { agent: "claude", status: "unknown" },
      { agent: "codex", status: "notInstalled" },
    ],
    freeDiskBytes: 11_400_000_000,
    missing: ["gh"],
  },
  publicHost: null,
};
const refused = {
  message: "mac-mini refused the sign-in.",
  command: "ssh mac-mini",
  update: null,
  versionsDiffer: false,
  stillRuns: false,
};

let list: ComputerView[];
let added: AddedComputer | null;
let container: HTMLElement;
let root: Root;

function computer(id: string, address: string, connection: ComputerConnection): ComputerView {
  return { id, name: address, address, connection, copy: { kind: "off" } };
}

async function backend(command: string, args: { input: { address: string }; computerId: string }) {
  switch (command) {
    case "computer_suggestions":
      return ["mac-mini", "dell"].filter((name) => list.every(({ address }) => address !== name));
    case "add_computer":
      if (added) {
        return added;
      }
      list = [...list, computer("new", args.input.address, connected)];
      return { kind: "added", computers: list };
    case "check_computer":
      list = list.map((item) => (item.id === args.computerId ? { ...item, connection: { kind: "connecting" } } : item));
      return list;
    case "remove_computer":
      list = list.filter(({ id }) => id !== args.computerId);
      return list;
    case "copies":
      return { holders: [] };
    default:
      return list;
  }
}

function Section() {
  return <ComputersSection view={{ letComputersIn: false }} offReason={null} onSwitch={() => undefined} actions={useComputers()} />;
}

function field(): HTMLInputElement {
  const found = container.querySelector<HTMLInputElement>('input[aria-label="SSH address of the computer"]');
  if (!found) {
    throw new Error("no address field");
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

async function click(name: string) {
  await act(async () => button(name).click());
}

async function submit() {
  await act(async () => field().closest("form")?.requestSubmit());
}

async function render(computers: ComputerView[]) {
  list = computers;
  await act(async () => root.render(<Section />));
}

beforeEach(() => {
  added = null;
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

describe("Settings > Computers", () => {
  it("shows the version, the free disk space, the agents and what is missing", async () => {
    await render([computer("c1", "build", connected)]);
    const text = container.textContent ?? "";
    expect(text).toContain("Connected");
    expect(text).toContain("crewdeck 0.7.0, 11 GB of disk space free");
    expect(text).toContain("Devin: signed in - Claude: installed, sign-in not known - Codex: not installed");
    expect(text).toContain("Missing there: gh, which GitHub pull requests need.");
  });

  it("warns about an address that looks public", async () => {
    const notConnected: ComputerConnection = { kind: "notConnected", problem: refused, tryingAgain: false };
    await render([
      computer("c1", "build", connected),
      computer("c2", "rented", { ...connected, publicHost: "203.0.113.7" }),
      computer("c3", "home", notConnected),
      computer("c4", "hosted", { ...notConnected, publicHost: "198.51.100.4" }),
    ]);
    const [, ...rows] = [...container.querySelectorAll(".settings-row")].map((row) => row.textContent ?? "");
    expect(rows[0]).not.toContain("looks public");
    expect(rows[1]).toContain("The address 203.0.113.7 looks public.");
    expect(rows[2]).not.toContain("looks public");
    expect(rows[3]).toContain("The address 198.51.100.4 looks public.");
  });

  it("warns about a public address next to the problem when a computer is not added", async () => {
    added = { kind: "notAdded", problem: refused, publicHost: "203.0.113.7" };
    await render([]);
    await click("mac-mini");
    await submit();
    const alert = () => container.querySelector('[role="alert"]')?.textContent ?? "";
    expect(alert()).toContain(refused.message);
    expect(alert()).toContain("The address 203.0.113.7 looks public.");
    added = { kind: "notAdded", problem: refused, publicHost: null };
    await submit();
    expect(alert()).toContain(refused.message);
    expect(alert()).not.toContain("looks public");
  });

  it("adds a computer from a name of the SSH settings", async () => {
    await render([]);
    expect(container.textContent).toContain("No other computers added yet");
    await click("mac-mini");
    expect(field().value).toBe("mac-mini");
    await submit();
    expect(invokeMock).toHaveBeenCalledWith("add_computer", { input: { address: "mac-mini" } });
    expect(field().value).toBe("");
    expect(button("Remove mac-mini")).toBeTruthy();
    expect(container.querySelector(".computer-names")?.textContent).not.toContain("mac-mini");
  });

  it("shows the command to run and keeps the address when the sign-in is refused", async () => {
    added = { kind: "notAdded", problem: refused };
    await render([]);
    await click("mac-mini");
    await submit();
    expect(container.textContent).toContain(refused.message);
    expect(container.querySelector(".command-pill")?.textContent).toBe("ssh mac-mini");
    expect(field().value).toBe("mac-mini");
    expect(list).toHaveLength(0);
  });

  it("says when it keeps trying and when it waits for the user", async () => {
    await render([
      computer("c1", "build", {
        kind: "notConnected",
        problem: { message: "The connection to build was lost.", command: null, update: null, versionsDiffer: false, stillRuns: false },
        tryingAgain: true,
      }),
      computer("c2", "mac-mini", { kind: "notConnected", problem: refused, tryingAgain: false }),
    ]);
    const [, ...rows] = [...container.querySelectorAll(".settings-row")].map((row) => row.textContent ?? "");
    expect(rows[0]).toContain("was lost. crewdeck keeps trying.");
    expect(rows[1]).not.toContain("keeps trying");
    expect(rows[1]).toContain("ssh mac-mini");
    await click("Check mac-mini again");
    expect(invokeMock).toHaveBeenCalledWith("check_computer", { computerId: "c2" });
    expect(button("Check mac-mini again").disabled).toBe(true);
  });

  it("loads the list again when a connection changes", async () => {
    await render([computer("c1", "build", { kind: "connecting" })]);
    expect(container.textContent).toContain("Connecting...");
    list = [computer("c1", "build", connected)];
    const [, changed] = listenMock.mock.calls.find(([name]) => name === "computers-changed") ?? [];
    await act(async () => changed({}));
    expect(container.textContent).toContain("crewdeck 0.7.0");
  });

  it("removes a computer only after a second press", async () => {
    await render([computer("c1", "build", connected)]);
    await click("Remove build");
    expect(container.textContent).toContain("The tasks, projects and settings there stay as they are.");
    await click("Keep");
    expect(list).toHaveLength(1);
    await click("Remove build");
    await click("Remove");
    expect(invokeMock).toHaveBeenCalledWith("remove_computer", { computerId: "c1" });
    expect(container.textContent).toContain("No other computers added yet");
  });
});

describe("the text before a computer is removed", () => {
  const away: ComputerConnection = { kind: "notConnected", problem: refused, tryingAgain: true };
  const off: ComputerCopy = { kind: "off" };
  const from: ComputerCopy = { kind: "from", copiedAtMs: 0, problem: null, leftOut: [] };

  it.each<[string, ComputerConnection, ComputerCopy, boolean]>([
    ["a copy and not connected", away, from, true],
    ["a copy and still connecting", { kind: "connecting" }, from, true],
    ["a first copy on its way and not connected", away, { kind: "notYet", problem: null }, true],
    ["a copy and connected", connected, { kind: "inSync", copiedAtMs: 0, leftOut: [] }, false],
    ["no copy and not connected", away, off, false],
    ["no copy and connected", connected, off, false],
  ])("says what to do there only when it cannot be told: %s", async (_case, connection, copy, isShown) => {
    await render([{ ...computer("c1", "build", connection), copy }]);
    await click("Remove build");
    const text = container.textContent ?? "";
    expect(text).toContain("The tasks, projects and settings there stay as they are.");
    expect(text.includes("nothing leaves it until you press Forget this copy there")).toBe(isShown);
  });
});

describe("the words about a computer", () => {
  it("round the free disk space down", () => {
    const sizes = [999_999, 640_000_000, 1_250_000_000, 9_960_000_000, 11_999_000_000];
    expect(sizes.map(diskText)).toEqual(["0 MB", "640 MB", "1.2 GB", "9.9 GB", "11 GB"]);
  });

  it("suggest only names that fit what is typed", () => {
    expect(matchingNames(["mac-mini", "dell"], "")).toEqual(["mac-mini", "dell"]);
    expect(matchingNames(["mac-mini", "dell"], "MAC")).toEqual(["mac-mini"]);
    expect(matchingNames(["mac-mini", "dell"], "dell")).toEqual([]);
  });
});
