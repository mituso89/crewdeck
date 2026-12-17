import { describe, expect, it } from "vitest";

import { decisionReceipt, noteReceipt, sentReceipt, statusLine } from "./receipt";

describe("receipts", () => {
  it("decision receipt uses the label and task key", () => {
    expect(decisionReceipt("Merge", "CR-5")).toBe('Chose "Merge" on CR-5');
  });

  it("note receipt uses the card title", () => {
    expect(noteReceipt("Checks passed")).toBe('Noted "Checks passed"');
  });

  it("sent receipt names the first mate", () => {
    expect(sentReceipt()).toBe("Sent to the first mate");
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
