import { describe, expect, it } from "vitest";

import { decisionReceipt, noteReceipt, queuedReceipt, statusLine } from "./receipt";

describe("receipts", () => {
  it("decision receipt uses the label and task key", () => {
    expect(decisionReceipt("Merge", "CR-5")).toBe('Chose "Merge" on CR-5');
  });

  it("note receipt uses the card title", () => {
    expect(noteReceipt("Checks passed")).toBe('Noted "Checks passed"');
  });

  it("queued receipt uses the task key", () => {
    expect(queuedReceipt("Fix the build", "CR-9")).toBe('Queued "Fix the build" as CR-9');
  });
});

describe("statusLine", () => {
  it("is null with nothing running", () => {
    expect(statusLine(0, "crewdeck")).toBeNull();
  });

  it("uses number words below ten", () => {
    expect(statusLine(1, "crewdeck")).toBe("One worker is on crewdeck.");
    expect(statusLine(3, "crewdeck")).toBe("Three workers are on crewdeck.");
    expect(statusLine(9, null)).toBe("Nine workers are on your projects.");
  });

  it("uses digits from ten", () => {
    expect(statusLine(12, "crewdeck")).toBe("12 workers are on crewdeck.");
  });
});
