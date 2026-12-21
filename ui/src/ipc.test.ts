import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import {
  addProject,
  answerCard,
  checkAgents,
  chooseProjectFolder,
  conversation,
  errorText,
  onStoreChanged,
  removeAnthropicKey,
  removeProject,
  saveAnthropicKey,
  setAgentModel,
  setClaudeSignIn,
  retryStartup,
  settings,
  snapshot,
  startup,
  steerTask,
  submitText,
  taskRecord,
} from "./ipc";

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
    invokeMock.mockResolvedValue({ lastSeq: 0 });
    await snapshot();
    expect(invokeMock).toHaveBeenCalledWith("snapshot");
  });

  it("calls the conversation command with no arguments", async () => {
    invokeMock.mockResolvedValue({ messages: [], cards: [] });
    await conversation();
    expect(invokeMock).toHaveBeenCalledWith("conversation");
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

  it("reads a task record by task id and steers under the input key", async () => {
    invokeMock.mockResolvedValue({});
    await taskRecord("t");
    const input = { taskId: "t", text: "try again" };
    await steerTask(input);
    expect(invokeMock).toHaveBeenCalledWith("task_record", { taskId: "t" });
    expect(invokeMock).toHaveBeenCalledWith("steer_task", { input });
  });

  it("calls settings commands with the Rust argument names mapped by Tauri", async () => {
    invokeMock.mockResolvedValue({});
    await settings();
    await setClaudeSignIn("apiKey");
    const model = { agent: "claude" as const, model: "opus" };
    await setAgentModel(model);
    expect(invokeMock).toHaveBeenCalledWith("settings");
    expect(invokeMock).toHaveBeenCalledWith("set_claude_sign_in", { signIn: "apiKey" });
    expect(invokeMock).toHaveBeenCalledWith("set_agent_model", { input: model });
  });

  it("passes the API key as a plain key argument and removal with no arguments", async () => {
    invokeMock.mockResolvedValue({});
    await saveAnthropicKey("secret");
    await removeAnthropicKey();
    expect(invokeMock).toHaveBeenCalledWith("save_anthropic_key", { key: "secret" });
    expect(invokeMock).toHaveBeenCalledWith("remove_anthropic_key");
  });

  it("passes project inputs and calls picker and agent check commands", async () => {
    invokeMock.mockResolvedValue({});
    const add = { path: "/repo" };
    const remove = { projectId: "p" };
    await addProject(add);
    await removeProject(remove);
    await chooseProjectFolder();
    await checkAgents();
    expect(invokeMock).toHaveBeenCalledWith("add_project", { input: add });
    expect(invokeMock).toHaveBeenCalledWith("remove_project", { input: remove });
    expect(invokeMock).toHaveBeenCalledWith("choose_project_folder");
    expect(invokeMock).toHaveBeenCalledWith("check_agents");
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
