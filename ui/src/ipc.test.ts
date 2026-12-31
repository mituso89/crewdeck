import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import {
  addProject,
  answerCard,
  checkAgent,
  checkAgents,
  chooseProjectFolder,
  conversation,
  errorText,
  firstStart,
  onStoreChanged,
  removeAnthropicKey,
  removeProject,
  setProjectBuilderModel,
  retryStartup,
  settings,
  snapshot,
  startup,
  steerTask,
  submitText,
  taskRecord,
} from "./ipc";
import { answering, asked } from "./testCore";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

const invokeMock = vi.mocked(invoke);
const listenMock = vi.mocked(listen);

beforeEach(() => {
  vi.clearAllMocks();
});

describe("ipc", () => {
  it("calls startup commands with no arguments", async () => {
    invokeMock.mockResolvedValue({ kind: "ready" });
    await startup();
    await retryStartup();
    expect(invokeMock).toHaveBeenCalledWith("startup");
    expect(invokeMock).toHaveBeenCalledWith("retry_startup");
  });

  it("calls the snapshot command with no arguments", async () => {
    invokeMock.mockImplementation(answering(() => ({ lastSeq: 0 })));
    await snapshot();
    expect(invokeMock).toHaveBeenCalledWith(...asked("snapshot"));
  });

  it("calls the conversation command with no arguments", async () => {
    invokeMock.mockImplementation(answering(() => ({ messages: [], cards: [] })));
    await conversation();
    expect(invokeMock).toHaveBeenCalledWith(...asked("conversation"));
  });

  it("passes submit text input under the input key", async () => {
    invokeMock.mockImplementation(answering(() => ({})));
    const input = { projectId: "p", text: "hello" };
    await submitText(input);
    expect(invokeMock).toHaveBeenCalledWith(...asked("submitText", input));
  });

  it("passes answer input under the input key", async () => {
    invokeMock.mockImplementation(answering(() => ({})));
    const input = { cardId: "c", optionId: "merge" };
    await answerCard(input);
    expect(invokeMock).toHaveBeenCalledWith(...asked("answerCard", input));
  });

  it("reads a task record by task id and steers under the input key", async () => {
    invokeMock.mockImplementation(answering(() => ({})));
    await taskRecord("t");
    const input = { taskId: "t", text: "try again" };
    await steerTask(input);
    expect(invokeMock).toHaveBeenCalledWith(...asked("taskRecord", { taskId: "t" }));
    expect(invokeMock).toHaveBeenCalledWith(...asked("steerTask", input));
  });

  it("calls settings commands with the Rust argument names mapped by Tauri", async () => {
    invokeMock.mockImplementation(answering(() => ({})));
    await settings();
    const model = { projectId: "p1", model: "claude-opus-5-6" };
    await setProjectBuilderModel(model);
    expect(invokeMock).toHaveBeenCalledWith(...asked("settings"));
    expect(invokeMock).toHaveBeenCalledWith(...asked("setProjectBuilderModel", model));
  });

  it("calls legacy key removal with no arguments", async () => {
    invokeMock.mockImplementation(answering(() => ({})));
    await removeAnthropicKey();
    expect(invokeMock).toHaveBeenCalledWith(...asked("removeAnthropicKey"));
  });

  it("passes project inputs and calls picker and agent check commands", async () => {
    invokeMock.mockImplementation(answering(() => ({})));
    const add = { path: "/repo" };
    const remove = { projectId: "p" };
    await addProject(add);
    await removeProject(remove);
    await chooseProjectFolder();
    await checkAgents();
    await checkAgent("devin");
    await firstStart();
    expect(invokeMock).toHaveBeenCalledWith(...asked("addProject", add));
    expect(invokeMock).toHaveBeenCalledWith(...asked("removeProject", remove));
    expect(invokeMock).toHaveBeenCalledWith("choose_project_folder");
    expect(invokeMock).toHaveBeenCalledWith(...asked("checkAgents"));
    expect(invokeMock).toHaveBeenCalledWith(...asked("checkAgent", { agent: "devin" }));
    expect(invokeMock).toHaveBeenCalledWith(...asked("firstStart"));
  });

  it("refuses an answer of another kind than the one it asked for", async () => {
    invokeMock.mockResolvedValue({ kind: "directions", value: [] });
    await expect(snapshot()).rejects.toEqual(
      new Error("crewdeck answered snapshot with directions instead of snapshot."),
    );
  });

  it("rejects with an Error carrying the backend command error's message", async () => {
    invokeMock.mockRejectedValue({ message: "task t not found" });
    await expect(taskRecord("t")).rejects.toEqual(new Error("task t not found"));
  });

  it("rejects with an Error carrying a plain string rejection", async () => {
    invokeMock.mockRejectedValue("invalid args `taskId` for command `task_record`");
    await expect(taskRecord("t")).rejects.toEqual(
      new Error("invalid args `taskId` for command `task_record`"),
    );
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

describe("errorText", () => {
  it("takes the message of a backend command error", () => {
    expect(errorText({ message: "task t not found" })).toBe("task t not found");
  });

  it("takes the message of a real Error", () => {
    expect(errorText(new Error("boom"))).toBe("boom");
  });

  it("keeps a plain string as is", () => {
    expect(errorText("no such command")).toBe("no such command");
  });

  it("falls back to a readable sentence for anything else", () => {
    const fallback = "Something went wrong.";
    expect(errorText(undefined)).toBe(fallback);
    expect(errorText(null)).toBe(fallback);
    expect(errorText(42)).toBe(fallback);
    expect(errorText({})).toBe(fallback);
    expect(errorText({ message: 7 })).toBe(fallback);
    expect(errorText({ message: "" })).toBe(fallback);
    expect(errorText("")).toBe(fallback);
    expect(errorText(new Error(""))).toBe(fallback);
  });
});
