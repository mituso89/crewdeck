// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { OtherComputer, Project, WaitingMessage } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { sendMessage } from "./sendMessage";
import { useWaitingMessages } from "./useWaitingMessages";
import { WaitingMessages } from "./WaitingMessages";

const snapshot = { lastSeq: 0, projects: [], tasks: [], taskKeys: [], openCards: [], activity: [], exchange: null };
const mini: OtherComputer = { id: "mini", name: "mac-mini", reachable: false, takenOver: false, seenAtMs: 1, snapshot };
const harbor = { id: "harbor", name: "harbor" } as Project;

let waiting: WaitingMessage[];
let cancelError: string | null;
let changed: () => void;
let container: HTMLElement;
let root: Root;

function message(id: string, more: Partial<WaitingMessage> = {}): WaitingMessage {
  return {
    id,
    computerId: "mini",
    projectId: "harbor",
    text: `Text of ${id}`,
    files: [],
    mayHaveArrived: false,
    createdAtMs: 1,
    ...more,
  };
}

function List() {
  return <WaitingMessages waiting={useWaitingMessages()} computers={[mini]} projects={[harbor]} />;
}

const toggle = () => container.querySelector<HTMLButtonElement>(".waiting-toggle");
const rows = () => [...container.querySelectorAll(".waiting-message")].map((row) => row.textContent ?? "");

async function render() {
  await act(async () => root.render(<List />));
}

beforeEach(() => {
  waiting = [];
  cancelError = null;
  invokeMock.mockImplementation(async (name: string, sent?: { messageId: string }) => {
    if (name === "send_to_computer") {
      return "waits";
    }
    if (name === "cancel_message") {
      waiting = waiting.filter(({ id }) => id !== sent?.messageId);
      if (cancelError) {
        throw { message: cancelError };
      }
    }
    return waiting;
  });
  listenMock.mockImplementation(async (_name: string, handler: () => void) => {
    changed = handler;
    return () => undefined;
  });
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

describe("messages that wait", () => {
  it("shows nothing while none waits, and counts them when some do", async () => {
    await render();
    expect(container.textContent).toBe("");
    waiting = [message("one"), message("two")];
    await act(async () => changed());
    expect(toggle()?.textContent).toBe("2 messages wait for mac-mini");
    expect(rows()).toEqual([]);
  });

  it("lists them and cancels one", async () => {
    waiting = [message("one"), message("two", { files: ["log.txt"] })];
    await render();
    await act(async () => toggle()?.click());
    expect(rows()[1]).toContain("harbor on mac-mini");
    expect(rows()[1]).toContain("With log.txt");
    const cancel = container.querySelector<HTMLButtonElement>('button[aria-label="Cancel the message: Text of one"]');
    await act(async () => cancel?.click());
    expect(invokeMock).toHaveBeenCalledWith("cancel_message", { computerId: "mini", messageId: "one" });
    expect(rows()).toHaveLength(1);
    expect(toggle()?.textContent).toBe("1 message waits for mac-mini");
  });

  it("says why one was not delivered and when one may have arrived", async () => {
    waiting = [message("one", { problem: "project not found" }), message("two", { mayHaveArrived: true })];
    await render();
    await act(async () => toggle()?.click());
    expect(toggle()?.textContent).toBe("1 message waits for mac-mini, 1 not delivered");
    expect(rows()[0]).toContain("Not delivered: project not found");
    expect(rows()[1]).toContain("No answer came when this was sent, so it may have arrived already.");
  });

  it("sends through the one way in for another computer", async () => {
    const text = { projectId: "harbor", text: "Fix it" };
    expect(await sendMessage(mini, text)).toBe("waits");
    expect(invokeMock).toHaveBeenCalledWith("send_to_computer", { input: { computerId: "mini", message: text } });
  });
});
