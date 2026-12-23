// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { MergeReview } from "@contract";

import { mergeReview } from "./ipc";
import { MergeChange } from "./MergeChange";

vi.mock("./ipc", () => ({ mergeReview: vi.fn() }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const review: MergeReview = {
  head: "head",
  reviewed: true,
  findings: [
    { file: "src/a.rs", line: 7, note: "<img src=x> unwraps **input**\nsee \u202egnp" },
    { file: "src/b.rs", line: null, note: "a second thing" },
  ],
};

let root: Root;
let container: HTMLElement;

async function render(maximized: boolean) {
  await act(async () => {
    root.render(
      <MergeChange cardId="card-1" maximized={maximized}>
        <iframe title="card" />
      </MergeChange>,
    );
  });
}

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  vi.mocked(mergeReview).mockResolvedValue(review);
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
