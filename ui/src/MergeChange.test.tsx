// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DiffLine, MergeFile, MergeFileDiff, MergeFiles, MergeReview } from "@contract";

import { mergeFileDiff, mergeFiles, mergeReview } from "./ipc";
import { MergeChange } from "./MergeChange";

vi.mock("./ipc", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./ipc")>()),
  mergeReview: vi.fn(),
  mergeFiles: vi.fn(),
  mergeFileDiff: vi.fn(),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const review: MergeReview = {
  head: "head",
  reviewed: true,
  findings: [
    { file: "src/a.rs", line: 7, note: "<img src=x> unwraps **input**\nsee \u202egnp" },
    { file: "src/b.rs", line: null, note: "a second thing" },
  ],
};

function file(index: number, path: string, more: Partial<MergeFile> = {}): MergeFile {
  return { index, path, change: "modified", binary: false, added: 1, removed: 0, secret: false, ...more };
}

const files: MergeFiles = {
  total: 3,
  added: 1204,
  removed: 7,
  secrets: 1,
  files: [
    file(2, "z/.env", { change: "added", secret: true }),
    file(0, "a<b>.ts", { change: "renamed", oldPath: "old\u202e.ts", note: "nowExecutable" }),
    file(1, "logo.png", { change: "deleted", binary: true }),
  ],
};

function line(kind: DiffLine["kind"], text = "", cutCharacters = 0): DiffLine {
  return { kind, text, cutCharacters };
}

const diff: MergeFileDiff = {
  shownLines: 3,
  totalLines: 3,
  lines: [
    line("hunk", "@@ -10,2 +12,2 @@ fn a()"),
    line("context", "\tkept"),
    line("removed", "<script>old</script>"),
    line("added", "new \u202e }"),
    line("noNewline"),
  ],
};

let opens = 0;
let root: Root;
let container: HTMLElement;

async function render(maximized: boolean) {
  await act(async () => {
    root.render(
      <MergeChange
        cardId="card-1"
        maximized={maximized}
        confirming={false}
        onOpen={() => {
          opens += 1;
        }}
      >
        <iframe title="card" />
      </MergeChange>,
    );
  });
}

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  opens = 0;
  vi.mocked(mergeReview).mockResolvedValue(review);
  vi.mocked(mergeFiles).mockResolvedValue(files);
  vi.mocked(mergeFileDiff).mockResolvedValue(diff);
});

afterEach(() => {
  act(() => root.unmount());
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("review findings on the merge card", () => {
  it("names the count and the first finding on the normal card", async () => {
    await render(false);
    const line = container.querySelector(".change-line");
    expect(line?.textContent).toContain("2 findings");
    expect(line?.textContent).toContain("src/a.rs:7");
    expect(line?.textContent).toContain("unwraps **input**");
  });

  it("lists every finding on the large card as plain text", async () => {
    await render(true);
    const items = [...container.querySelectorAll(".change-findings li")];
    expect(items).toHaveLength(2);
    expect(items[0].textContent).toContain("<img src=x> unwraps **input**\nsee U+202Egnp");
    expect(items[1].textContent).toContain("src/b.rs");
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector(".change-findings")?.getAttribute("tabindex")).toBe("0");
  });

  it.each([
    [{ ...review, findings: [] }, "No findings"],
    [{ ...review, reviewed: false, findings: [] }, "No review of this commit"],
  ])("says in a few words when there is nothing to show", async (empty, words) => {
    vi.mocked(mergeReview).mockResolvedValue(empty);
    await render(false);
    expect(container.querySelector(".change-line")?.textContent?.trim()).toBe(words);
    await render(true);
    expect(container.querySelector(".change-findings")?.textContent).toContain(`${words}.`);
  });

  it("says when the review could not be read", async () => {
    vi.mocked(mergeReview).mockRejectedValue(new Error("store closed"));
    await render(false);
    expect(container.textContent).toContain("The review could not be read: store closed");
  });

  it("adds nothing to a merge card that is not a local one", async () => {
    vi.mocked(mergeReview).mockResolvedValue(null);
    vi.mocked(mergeFiles).mockResolvedValue(null);
    await render(true);
    expect(container.querySelector("iframe")).not.toBeNull();
    expect(container.querySelector(".change-side, .change-line")).toBeNull();
  });

  it("keeps the card text in place when the card changes size", async () => {
    await render(false);
    const frame = container.querySelector("iframe");
    await render(true);
    expect(container.querySelector("iframe")).toBe(frame);
  });
});

describe("changed files on the merge card", () => {
  it("counts files and lines, names a secret file and opens the change from the normal card", async () => {
    await render(false);
    const bar = container.querySelector(".change-bar");
    expect(bar?.textContent).toContain("3 files");
    expect(bar?.textContent).toContain("+1,204 lines added");
    expect(bar?.querySelector(".file-secret")?.textContent).toBe("z/.env may hold secrets");
    const open = container.querySelector<HTMLButtonElement>(".change-open");
    expect(open?.getAttribute("aria-keyshortcuts")).toBe("Control+I");
    act(() => open?.click());
    expect(opens).toBe(1);
    await render(true);
    expect(document.activeElement?.className).toBe("change-side");
    await render(false);
    expect(document.activeElement).toBe(container.querySelector(".change-open"));
  });

  it("moves focus into the change when a key makes the card large, but never out of a field", async () => {
    await render(false);
    await render(true);
    expect(document.activeElement?.className).toBe("change-side");
    await render(false);
    expect(document.activeElement).toBe(container.querySelector(".change-open"));
    const field = document.createElement("input");
    document.body.appendChild(field);
    field.focus();
    await render(true);
    expect(document.activeElement).toBe(field);
    field.remove();
  });

  it("shows each file with its kind, old name and counts as plain text", async () => {
    await render(true);
    const rows = [...container.querySelectorAll(".file-row")].map((entry) => entry.textContent);
    expect(rows).toHaveLength(3);
    expect(rows[0]).toContain("added");
    expect(rows[0]).toContain("may hold secrets");
    expect(rows[1]).toContain("oldU+202E.ts \u2192 a<b>.ts");
    expect(rows[1]).toContain("renamed \u00b7 now executable");
    expect(rows[2]).toContain("deleted \u00b7 binary");
    expect(rows[2]).not.toContain("+");
  });

  it("says how many files are left out", async () => {
    vi.mocked(mergeFiles).mockResolvedValue({ ...files, total: 1303 });
    await render(true);
    expect(container.querySelector(".change-cut")?.textContent).toBe(
      "The first 3 files are listed. 1,300 more are not shown.",
    );
  });

  it.each([false, true])("says when the files could not be read (large: %s)", async (large) => {
    vi.mocked(mergeFiles).mockRejectedValue(new Error("bad object"));
    await render(large);
    expect(container.textContent).toContain("The files could not be read: bad object");
  });
});

describe("the diff of one file", () => {
  async function open(index: number) {
    await render(true);
    await act(async () => {
      container.querySelector<HTMLButtonElement>(`[data-file="${index}"]`)?.click();
    });
  }

  it("loads only when asked and shows numbered lines as plain text", async () => {
    await render(true);
    expect(mergeFileDiff).not.toHaveBeenCalled();
    await open(0);
    expect(vi.mocked(mergeFileDiff).mock.calls).toEqual([["card-1", 0]]);
    const rows = [...container.querySelectorAll(".diff-line")].map((row) =>
      [...row.children].map((part) => part.textContent).join("|"),
    );
    expect(rows).toEqual([
      "|||@@ -10,2 +12,2 @@ fn a()",
      "10|12||\tkept",
      "11||-|<script>old</script>",
      "|13|+|new U+202E }",
      "|||No line break at the end of the file",
    ]);
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("del")?.textContent).toContain("old");
    expect(container.querySelector("ins")?.textContent).toContain("new");
    expect(container.querySelector<HTMLElement>(".change-main")?.hidden).toBe(true);
  });

  it("moves focus into the diff and back to the file on Escape without closing the card", async () => {
    await open(0);
    expect(document.activeElement?.className).toBe("diff-body");
    const reached = vi.fn();
    window.addEventListener("keydown", reached);
    await act(async () => {
      document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    window.removeEventListener("keydown", reached);
    expect(reached).not.toHaveBeenCalled();
    expect(container.querySelector(".diff")).toBeNull();
    expect((document.activeElement as HTMLElement).dataset.file).toBe("0");
    expect(container.querySelector<HTMLElement>(".change-main")?.hidden).toBe(false);
  });

  it("says plainly what is cut and how much", async () => {
    vi.mocked(mergeFileDiff).mockResolvedValue({
      shownLines: 3000,
      totalLines: 12000,
      lines: [line("added", "xxx", 88000)],
    });
    await open(0);
    const cuts = [...container.querySelectorAll(".diff .change-cut")].map((part) => part.textContent);
    expect(cuts).toEqual([
      "Cut: 3,000 of 12,000 lines of this diff are shown, 9,000 are not. 1 long line is cut where marked.",
      "Cut: 3,000 of 12,000 lines of this diff are shown, 9,000 are not. 1 long line is cut where marked.",
    ]);
    expect(container.querySelector(".diff-cut")?.textContent).toContain("88,000 more characters cut");
  });

  it("says that an added or deleted file without content is empty", async () => {
    vi.mocked(mergeFiles).mockResolvedValue({
      total: 2,
      added: 0,
      removed: 0,
      secrets: 0,
      files: [
        file(0, "pkg/__init__.py", { change: "added", added: 0 }),
        file(1, "logs/.gitkeep", { change: "deleted", added: 0 }),
      ],
    });
    vi.mocked(mergeFileDiff).mockResolvedValue({ shownLines: 0, totalLines: 0, lines: [] });
    await open(0);
    expect(container.querySelector(".diff-body")?.textContent).toBe("This file is empty.");
    await open(1);
    expect(container.querySelector(".diff-body")?.textContent).toBe("This file was empty.");
  });

  it("explains a binary file, an unchanged file and a failed read", async () => {
    vi.mocked(mergeFileDiff).mockResolvedValue({ shownLines: 0, totalLines: 0, lines: [] });
    await open(1);
    expect(container.querySelector(".diff")?.textContent).toContain("binary file, so there is no text to show");
    await open(0);
    expect(container.querySelector(".diff")?.textContent).toContain("content of this file did not change");
    vi.mocked(mergeFileDiff).mockRejectedValue(new Error("bad object"));
    await open(2);
    expect(container.querySelector(".diff")?.textContent).toContain("The diff could not be read: bad object");
  });
});
