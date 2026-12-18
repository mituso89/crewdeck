import { describe, expect, it } from "vitest";

import { posterLabel } from "./CardDeck";

describe("posterLabel", () => {
  it("names the first mate", () => {
    expect(posterLabel("firstMate")).toBe("first mate");
  });

  it("names crew-posted cards crewmate", () => {
    expect(posterLabel("crewmate")).toBe("crewmate");
    expect(posterLabel("permission")).toBe("crewmate");
  });

  it("names the app crewdeck", () => {
    expect(posterLabel("app")).toBe("crewdeck");
  });
});
