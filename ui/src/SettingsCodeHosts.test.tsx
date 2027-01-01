// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CodeHostToken, CodeHostView } from "@contract";

const { invokeMock, listenMock } = vi.hoisted(() => ({ invokeMock: vi.fn(), listenMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

import { requestWords } from "./codeHosts";
import { eventWords } from "./events";
import { CodeHostsSection } from "./SettingsCodeHosts";
import { useCodeHosts } from "./useCodeHosts";
import { answering, asked } from "./testCore";

const savedAt = new Date(2026, 11, 28, 9, 5).getTime();

let hosts: CodeHostView[];
let refusal: string | null;
let container: HTMLElement;
let root: Root;

function host(id: string, address: string, token: CodeHostToken): CodeHostView {
  return { id, address, kind: "gitLab", token };
}

interface Args {
  address: string;
  codeHostId: string;
}

async function backend(command: string, input: Args) {
  if (command === "codeHosts") {
    return hosts;
  }
  if (refusal) {
    throw { message: refusal };
  }
  if (command === "saveCodeHost") {
    const token = { kind: "saved" as const, updatedAtMs: savedAt };
    hosts = [
      ...hosts.filter(({ address }) => address !== input.address),
      host("new", input.address, token),
    ];
    return hosts;
  }
  hosts = hosts.filter(({ id }) => id !== input.codeHostId);
  return hosts;
}

function Section() {
  return <CodeHostsSection actions={useCodeHosts()} />;
}

function field(label: string): HTMLInputElement {
  const found = container.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`);
  if (!found) {
    throw new Error(`no field ${label}`);
  }
  return found;
}

async function click(name: string) {
  const found = [...container.querySelectorAll("button")].find(
    (item) => item.getAttribute("aria-label") === name || item.textContent === name,
  );
  if (!found) {
    throw new Error(`no button ${name}`);
  }
  await act(async () => found.click());
}

async function fill(label: string, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  await act(async () => {
    setter?.call(field(label), value);
    field(label).dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function submit(label: string) {
  await act(async () => field(label).closest("form")?.requestSubmit());
}

beforeEach(async () => {
  hosts = [
    host("h1", "gitlab.com", { kind: "saved", updatedAtMs: savedAt }),
    host("h2", "gitlab.example.test", { kind: "missing" }),
    host("h3", "git.example.test", { kind: "onlyInMemory", reason: "no secret service" }),
  ];
  refusal = null;
  invokeMock.mockImplementation(answering(backend));
  listenMock.mockResolvedValue(() => undefined);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(<Section />));
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  invokeMock.mockReset();
  listenMock.mockReset();
});

describe("Settings > Code hosts", () => {
  it("shows each server and what is wrong with its token", () => {
    const titles = [...container.querySelectorAll(".service-key-title")].map((title) => title.textContent);
    expect(titles).toEqual(["gitlab.com", "gitlab.example.test", "git.example.test"]);
    expect(container.textContent).toContain("GitLab - token missing");
    const notes = [...container.querySelectorAll(".service-key-note")].map((note) => note.textContent);
    expect(notes).toHaveLength(2);
    expect(notes[0]).toContain("Press Replace token");
    expect(notes[1]).toContain("no secret service");
  });

  it("adds a server with a hidden token and empties the form", async () => {
    expect(field("Address of the GitLab server").value).toBe("gitlab.com");
    expect(field("Access token").type).toBe("password");
    await fill("Address of the GitLab server", "code.example.test");
    await fill("Access token", "a-token");
    await submit("Access token");
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("saveCodeHost", { kind: "gitLab", address: "code.example.test", token: "a-token" }));
    expect(field("Access token").value).toBe("");
    expect(container.textContent).toContain("code.example.test");
  });

  it("adds an Azure DevOps organization with its own words", async () => {
    const address = field("Address of the Azure DevOps organization");
    expect(address.value).toBe("dev.azure.com/");
    await fill("Address of the Azure DevOps organization", "dev.azure.com/example");
    const form = address.closest("form");
    const token = form?.querySelector<HTMLInputElement>('input[type="password"]');
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    await act(async () => {
      setter?.call(token, "a-token");
      token?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => form?.requestSubmit());
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("saveCodeHost", { kind: "azureDevOps", address: "dev.azure.com/example", token: "a-token" }));
  });

  it("keeps what was typed when the server refuses the token", async () => {
    refusal = "GitLab at gitlab.com does not accept this access token; nothing was saved";
    await fill("Access token", "wrong");
    await submit("Access token");
    expect(container.textContent).toContain(refusal);
    expect(field("Access token").value).toBe("wrong");
  });

  it("replaces the token of a known server", async () => {
    await click("Replace the token for gitlab.example.test");
    const label = "New token for gitlab.example.test";
    await fill(label, "new-token");
    await submit(label);
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("saveCodeHost", { kind: "gitLab", address: "gitlab.example.test", token: "new-token" }));
    expect(container.querySelector(`[aria-label="${label}"]`)).toBeNull();
  });

  it("removes a server only after a second press that says what is lost", async () => {
    await click("Remove gitlab.com");
    expect(container.textContent).toContain("also deletes its access token");
    await click("Keep");
    expect(hosts).toHaveLength(3);
    await click("Remove gitlab.com");
    await act(async () => container.querySelector<HTMLButtonElement>(".btn.danger")?.click());
    expect(invokeMock).toHaveBeenLastCalledWith(...asked("removeCodeHost", { codeHostId: "h1" }));
    expect(hosts).toHaveLength(2);
  });
});

describe("the words of a code host", () => {
  it("follow the address of the request", () => {
    const gitLab = "https://gitlab.com/acme/tools/demo/-/merge_requests/7";
    const gitHub = "https://github.com/acme/demo/pull/7";
    expect(requestWords(gitLab)).toEqual({ host: "GitLab", request: "Merge request" });
    expect(requestWords(gitHub)).toEqual({ host: "GitHub", request: "Pull request" });
    const azure = "https://dev.azure.com/example/My%20Shop/_git/web/pullrequest/7";
    expect(requestWords(azure)).toEqual({ host: "Azure DevOps", request: "Pull request" });
    const event = (type: "pullRequestOpened" | "pullRequestMergeSent", url: string) =>
      eventWords({
        id: 1,
        taskId: "t",
        atMs: 1,
        kind:
          type === "pullRequestOpened"
            ? { type, url, head: "a", number: 7, branch: "b" }
            : { type, cardId: "c", url, head: "a" },
      } as unknown as Parameters<typeof eventWords>[0]);
    expect(event("pullRequestOpened", gitLab)).toBe("Merge request opened");
    expect(event("pullRequestOpened", gitHub)).toBe("Pull request opened");
    expect(event("pullRequestMergeSent", gitLab)).toBe("Merge sent to GitLab");
    expect(event("pullRequestMergeSent", gitHub)).toBe("Merge sent to GitHub");
  });
});
