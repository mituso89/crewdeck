import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { answerCard, onStoreChanged, snapshot, submitText } from "./ipc";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

const invokeMock = vi.mocked(invoke);
const listenMock = vi.mocked(listen);

beforeEach(() => {
  vi.clearAllMocks();
});

describe("ipc", () => {
  it("calls the snapshot command with no arguments", async () => {
    invokeMock.mockResolvedValue({ lastSeq: 0 });
    await snapshot();
    expect(invokeMock).toHaveBeenCalledWith("snapshot");
  });

  it("passes submit text input under the input key", async () => {
    invokeMock.mockResolvedValue({});
    const input = { projectId: "p", text: "hello" };
    await submitText(input);
    expect(invokeMock).toHaveBeenCalledWith("submit_text", { input });
  });

  it("passes answer input under the input key", async () => {
    invokeMock.mockResolvedValue({});
    const input = { cardId: "c", optionId: "merge" };
    await answerCard(input);
    expect(invokeMock).toHaveBeenCalledWith("answer_card", { input });
  });

  it("forwards store-changed payloads to the handler", async () => {
    listenMock.mockResolvedValue(() => {});
    const seen: number[] = [];
    await onStoreChanged((payload) => seen.push(payload.lastSeq));
    const callback = listenMock.mock.calls[0][1];
    callback({ event: "store-changed", id: 1, payload: { lastSeq: 7 } });
    expect(seen).toEqual([7]);
    expect(listenMock.mock.calls[0][0]).toBe("store-changed");
  });
});
