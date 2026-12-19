// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { Snapshot, StartupView } from "@contract";

import { retryStartup, startup } from "./ipc";
import { StartupGate } from "./StartupGate";

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return {
    ...original,
    startup: vi.fn(),
    retryStartup: vi.fn(),
    snapshot: vi.fn(),
    onStoreChanged: vi.fn(),
  };
});

const startupMock = vi.mocked(startup);
const retryMock = vi.mocked(retryStartup);

async function ipcModule() {
  return import("./ipc");
}

function emptySnapshot(): Snapshot {
  return {
    lastSeq: 0,
    projects: [],
    tasks: [],
    openCards: [],
    activity: [],
    exchange: null,
  };
}

async function renderGate() {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(<StartupGate />);
  });
  await act(async () => Promise.resolve());
  return { container, root };
}

afterEach(() => {
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("StartupGate", () => {
  it("renders the busy notice with the folder", async () => {
    startupMock.mockResolvedValue({ kind: "busy", folder: "/data/crewdeck" });
    const { container, root } = await renderGate();
    expect(container.textContent).toContain("crewdeck is already open on this folder");
    expect(container.textContent).toContain("/data/crewdeck");
    expect(container.textContent).toContain("Retry");
    await act(async () => root.unmount());
  });

  it("retries and stays on the notice with a still-in-use line when busy", async () => {
    const busy: StartupView = { kind: "busy", folder: "/data/crewdeck" };
    startupMock.mockResolvedValue(busy);
    retryMock.mockResolvedValue(busy);
    const { container, root } = await renderGate();
    const button = [...container.querySelectorAll("button")].find((candidate) =>
      candidate.textContent?.includes("Retry"),
    );
    await act(async () => {
      button?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
      await Promise.resolve();
    });
    expect(retryMock).toHaveBeenCalled();
    expect(container.textContent).toContain("Still in use");
    await act(async () => root.unmount());
  });

  it("shows startup errors and offers retry", async () => {
    startupMock.mockRejectedValue(new Error("database is corrupt"));
    const { container, root } = await renderGate();
    expect(container.textContent).toContain("crewdeck could not open its data folder");
    expect(container.textContent).toContain("database is corrupt");
    expect(container.textContent).toContain("Retry");
    await act(async () => root.unmount());
  });

  it("shows retry errors instead of the still-in-use line", async () => {
    startupMock.mockResolvedValue({ kind: "busy", folder: "/data/crewdeck" });
    retryMock.mockRejectedValue(new Error("lock file cannot be read"));
    const { container, root } = await renderGate();
    const button = [...container.querySelectorAll("button")].find((candidate) =>
      candidate.textContent?.includes("Retry"),
    );
    await act(async () => {
      button?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
      await Promise.resolve();
    });
    expect(container.textContent).toContain("lock file cannot be read");
    expect(container.textContent).not.toContain("Still in use");
    await act(async () => root.unmount());
  });

  it("mounts the app once startup is ready", async () => {
    startupMock.mockResolvedValue({ kind: "ready" });
    const ipc = await ipcModule();
    vi.mocked(ipc.snapshot).mockResolvedValue(emptySnapshot());
    vi.mocked(ipc.onStoreChanged).mockResolvedValue(() => {});
    const { container, root } = await renderGate();
    await act(async () => Promise.resolve());
    expect(container.textContent).toContain("All projects");
    await act(async () => root.unmount());
  });
});
