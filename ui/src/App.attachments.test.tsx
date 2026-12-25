// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DroppedFiles, FileDrag, Project, Snapshot, SubmitText } from "@contract";

import { App } from "./App";
import { clipboardPicture, droppedFiles, onFileDrag, onStoreChanged, pictureSupport, snapshot, submitText } from "./ipc";

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return {
    ...original,
    snapshot: vi.fn(),
    onStoreChanged: vi.fn(),
    submitText: vi.fn(),
    pictureSupport: vi.fn(),
    clipboardPicture: vi.fn(),
    droppedFiles: vi.fn(),
    onFileDrag: vi.fn(),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PNG = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff]);
const LONG = `${"line\n".repeat(60)}<b>end</b>`;
const alpha: Project = {
  id: "alpha",
  name: "alpha",
  repoPath: "/repos/alpha",
  care: "default",
  workerLocation: "local",
finishMode: "land", shareCards: false,
  crewAgent: "claude",
  createdAtMs: 0,
};
const snap: Snapshot = {
  lastSeq: 1,
  projects: [alpha],
  tasks: [],
  taskKeys: [],
  openCards: [],
  activity: [],
  exchange: null,
};

let root: Root | null = null;
let fileDrag: (drag: FileDrag) => void = () => {};

const field = () => document.querySelector<HTMLTextAreaElement>(".input textarea")!;
const names = () => [...document.querySelectorAll(".attachments .attachment-name")].map((name) => name.textContent);
const problems = () => [...document.querySelectorAll(".attachment-problem")].map((problem) => problem.textContent);
const button = (label: string) => document.querySelector<HTMLButtonElement>(`button[aria-label^="${label}"]`)!;
const dialog = () => document.querySelector<HTMLElement>('[role="dialog"]');
const receipt = () => document.querySelector(".receipt")?.textContent;

async function flush() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 5));
  });
}

async function click(target: HTMLElement) {
  await act(async () => target.click());
  await flush();
}

async function paste(data: { text?: string; files?: File[]; types?: string[] }): Promise<boolean> {
  const event = new Event("paste", { bubbles: true, cancelable: true });
  const types = data.types ?? [...(data.text ? ["text/plain"] : []), ...(data.files ? ["Files"] : [])];
  Object.assign(event, {
    clipboardData: { types, files: data.files ?? [], getData: (type: string) => (type === "text/plain" ? (data.text ?? "") : "") },
  });
  await act(async () => {
    field().dispatchEvent(event);
  });
  await flush();
  return event.defaultPrevented;
}

async function drag(...drags: FileDrag[]) {
  for (const next of drags) {
    await act(async () => fileDrag(next));
  }
  await flush();
}

async function press(key: string) {
  await act(async () => {
    (document.activeElement ?? field()).dispatchEvent(
      new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }),
    );
  });
  await flush();
}

async function pressMouseOn(target: Element) {
  await act(async () => {
    const event = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
    if (target.dispatchEvent(event)) {
      const focusable = target.closest<HTMLElement>("button, textarea, input, [tabindex]");
      if (focusable) {
        focusable.focus();
      } else {
        (document.activeElement as HTMLElement | null)?.blur();
      }
    }
  });
  await flush();
}

async function send() {
  field().focus();
  await press("Enter");
}

const png = (name = "shot.png") => new File([PNG], name);
const sent = () => vi.mocked(submitText).mock.calls.map(([input]) => input);

beforeEach(async () => {
  window.localStorage.clear();
  vi.mocked(onStoreChanged).mockResolvedValue(() => {});
  vi.mocked(onFileDrag).mockImplementation((handler) => {
    fileDrag = handler;
    return Promise.resolve(() => {});
  });
  vi.mocked(snapshot).mockResolvedValue(snap);
  vi.mocked(submitText).mockResolvedValue({} as Awaited<ReturnType<typeof submitText>>);
  vi.mocked(pictureSupport).mockResolvedValue({ type: "accepted" });
  const container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root?.render(<App />));
  await flush();
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("attachments in the message box", () => {
  it("sends a pasted picture without any text and empties the box", async () => {
    expect(await paste({ files: [png()] })).toBe(true);
    expect(names()).toEqual(["shot.png"]);
    await send();
    expect(sent()).toEqual<SubmitText[]>([
      { projectId: "alpha", text: "", attachments: [{ name: "shot.png", base64: "iVBORw0KGgoA/w==" }] },
    ]);
    expect(names()).toEqual([]);
  });

  it("asks the app for the picture when the page gets nothing from the clipboard", async () => {
    vi.mocked(clipboardPicture).mockResolvedValue({ base64: "iVBORw0KGgoA/w==" });
    expect(await paste({})).toBe(true);
    expect(names()).toEqual(["Pasted picture"]);
    vi.mocked(clipboardPicture).mockResolvedValue({});
    await paste({});
    expect(names()).toEqual(["Pasted picture"]);
    vi.mocked(clipboardPicture).mockRejectedValue(new Error("Too big."));
    await paste({});
    expect(problems()).toEqual(["The picture could not be pasted. Too big."]);
  });

  it("leaves a short paste to the box and never looks at the clipboard for it", async () => {
    expect(await paste({ text: "short" })).toBe(false);
    expect(names()).toEqual([]);
    expect(clipboardPicture).not.toHaveBeenCalled();
  });

  it("attaches a picture copied in a browser, which comes with HTML", async () => {
    vi.mocked(clipboardPicture).mockResolvedValue({ base64: "iVBORw0KGgoA/w==" });
    await paste({ types: ["text/html"] });
    expect(names()).toEqual(["Pasted picture"]);
  });

  it("leaves copied HTML without a picture to the box", async () => {
    vi.mocked(clipboardPicture).mockResolvedValue({});
    expect(await paste({ types: ["text/html"] })).toBe(false);
    expect(names()).toEqual([]);
    expect(problems()).toEqual([]);
  });

  it("turns a long paste into a text file, shows it as plain text, and puts it back in one click", async () => {
    expect(await paste({ text: LONG })).toBe(true);
    expect(field().value).toBe("");
    expect(names()).toEqual(["Pasted text 1.txt"]);
    await click(button("Open Pasted text 1.txt"));
    expect(dialog()?.querySelector("pre")?.textContent).toBe(LONG);
    expect(dialog()?.querySelector("b")).toBeNull();
    await press("Escape");
    expect(dialog()).toBeNull();
    await click(button("Put Pasted text 1.txt back"));
    expect(field().value).toBe(LONG);
    expect(names()).toEqual([]);
    await send();
    expect(sent()).toEqual([{ projectId: "alpha", text: LONG.trim() }]);
  });

  it("opens a picture larger by keyboard and gives the focus back", async () => {
    await paste({ files: [png()] });
    const open = button("Open shot.png, picture, 10 B");
    open.focus();
    await click(open);
    expect(dialog()?.getAttribute("aria-label")).toBe("shot.png");
    expect(dialog()?.querySelector("img")?.src).toBe("data:image/png;base64,iVBORw0KGgoA/w==");
    expect(dialog()?.contains(document.activeElement)).toBe(true);
    await press("Escape");
    expect(document.activeElement).toBe(open);
    expect(names()).toEqual(["shot.png"]);
  });

  it.each(["img", ".viewer-name", ".viewer"])("still closes with Escape after a click on %s", async (part) => {
    await paste({ files: [png()] });
    await click(button("Open shot.png"));
    await pressMouseOn(dialog()!.parentElement!.querySelector(part)!);
    expect(dialog()?.contains(document.activeElement)).toBe(true);
    await press("Escape");
    expect(dialog()).toBeNull();
    expect(names()).toEqual(["shot.png"]);
  });

  it("leaves a click on the shown text to the browser, so it can be selected", async () => {
    await paste({ text: LONG });
    await click(button("Open Pasted text 1.txt"));
    const text = dialog()!.querySelector("pre")!;
    await pressMouseOn(text);
    expect(document.activeElement).toBe(text);
    await press("Escape");
    expect(dialog()).toBeNull();
  });

  it("takes dropped files, says why one is refused, and keeps the others", async () => {
    const form = document.querySelector(".input")!;
    await drag({ type: "over" });
    expect(form.classList.contains("dropping")).toBe(true);
    await drag({ type: "left" });
    expect(form.classList.contains("dropping")).toBe(false);
    expect(droppedFiles).not.toHaveBeenCalled();
    vi.mocked(droppedFiles).mockResolvedValue({
      files: [
        { name: "notes.md", base64: "bm90ZXM=" },
        { name: "shot.png", base64: "iVBORw0KGgoA/w==" },
      ],
      problems: ['"tool.exe" is not a picture.'],
    });
    await drag({ type: "over" }, { type: "dropped" });
    expect(form.classList.contains("dropping")).toBe(false);
    expect(names()).toEqual(["notes.md", "shot.png"]);
    expect(problems()).toEqual(['"tool.exe" is not a picture.']);
    expect(document.activeElement).toBe(field());
    await click(button("Remove notes.md"));
    expect(names()).toEqual(["shot.png"]);
  });

  it("attaches a file dropped while a picture is open and keeps the focus in the viewer", async () => {
    await paste({ files: [png()] });
    await click(button("Open shot.png"));
    vi.mocked(droppedFiles).mockResolvedValue({ files: [{ name: "notes.md", base64: "bm90ZXM=" }], problems: [] });
    await drag({ type: "over" }, { type: "dropped" });
    expect(names()).toEqual(["shot.png", "notes.md"]);
    expect(dialog()?.contains(document.activeElement)).toBe(true);
    await press("Escape");
    expect(dialog()).toBeNull();
    expect(names()).toEqual(["shot.png", "notes.md"]);
  });

  it("keeps what was said about the first of two quick drops", async () => {
    const answers: ((read: DroppedFiles) => void)[] = [];
    vi.mocked(droppedFiles).mockImplementation(() => new Promise((resolve) => answers.push(resolve)));
    await drag({ type: "dropped" }, { type: "dropped" });
    await act(async () => answers[0]?.({ files: [], problems: ['"tool.exe" is not a picture.'] }));
    await act(async () => answers[1]?.({ files: [], problems: [] }));
    expect(problems()).toEqual(['"tool.exe" is not a picture.']);
  });

  it("does not send a picture to an agent that cannot take it", async () => {
    vi.mocked(pictureSupport).mockResolvedValue({ type: "refused", reason: "Claude does not accept pictures." });
    await paste({ files: [png()] });
    expect(problems()).toEqual(["Claude does not accept pictures."]);
    await send();
    expect(submitText).not.toHaveBeenCalled();
    expect(receipt()).toContain("Not sent: this project's crew cannot get the picture.");
    expect(names()).toEqual(["shot.png"]);
    await click(button("Remove shot.png"));
    expect(problems()).toEqual([]);
  });

  it("says first what stops sending, before the files that were refused", async () => {
    vi.mocked(pictureSupport).mockResolvedValue({ type: "refused", reason: "Claude does not accept pictures." });
    await paste({ files: [png(), new File([Uint8Array.from([0, 255])], "tool.exe")] });
    expect(problems()).toHaveLength(2);
    expect(problems()[0]).toBe("Claude does not accept pictures.");
    expect(problems()[1]).toContain("tool.exe");
  });

  it("says so and still sends when the agent could not be asked", async () => {
    vi.mocked(pictureSupport).mockResolvedValue({ type: "unknown", reason: "Could not check." });
    await paste({ files: [png()] });
    expect(document.querySelector(".attachment-notice")?.textContent).toBe("Could not check.");
    await send();
    expect(sent()).toHaveLength(1);
  });

  it("keeps text and files when sending fails, and sends once for two presses", async () => {
    vi.mocked(submitText).mockRejectedValueOnce(new Error("disk full"));
    await paste({ files: [png()] });
    await send();
    expect(receipt()).toBe("disk full");
    expect(names()).toEqual(["shot.png"]);
    let finish: () => void = () => {};
    vi.mocked(submitText).mockReturnValueOnce(
      new Promise((resolve) => {
        finish = () => resolve({} as Awaited<ReturnType<typeof submitText>>);
      }),
    );
    await send();
    await send();
    expect(submitText).toHaveBeenCalledTimes(2);
    await paste({ files: [png("later.png")] });
    await act(async () => finish());
    await flush();
    expect(names()).toEqual(["later.png"]);
  });

  it("tells a screen reader what was attached and removed", async () => {
    const spoken = () => [...document.querySelectorAll('.input [role="status"]')].map((status) => status.textContent);
    await paste({ files: [png()] });
    expect(spoken()).toContain("Attached shot.png, 10 B");
    await click(button("Remove shot.png"));
    expect(spoken()).toContain("Removed shot.png");
  });
});
