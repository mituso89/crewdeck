// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Project, ProjectCheck } from "@contract";

import { ProjectChecks, type ProjectChecksProps } from "./SettingsChecks";

const harbor = { id: "p1", name: "harbor" } as Project;
const npmTest: ProjectCheck = { id: "c1", projectId: "p1", command: "npm test", minutes: 30 };

let container: HTMLDivElement;
let root: Root;
let props: ProjectChecksProps;

async function show(checks: ProjectCheck[]) {
  props = { ...props, checks };
  await act(async () => root.render(<ProjectChecks project={harbor} {...props} />));
}

function find<T extends Element>(selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
}

const command = () => find<HTMLInputElement>('input[aria-label="harbor required check to add"]');
const newMinutes = () =>
  find<HTMLInputElement>('input[aria-label="Time limit of the new required check for harbor, in minutes"]');
const savedMinutes = () => find<HTMLInputElement>('input[aria-label="Time limit of npm test in harbor, in minutes"]');
const add = () => find<HTMLButtonElement>('button[aria-label="Add this required check to harbor"]');
const listed = () => [...container.querySelectorAll(".remembered-list code")].map((entry) => entry.textContent);

async function type(input: HTMLInputElement, text: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function press(input: HTMLInputElement, key: string) {
  await act(async () => {
    input.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
  });
}

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  props = {
    checks: [],
    onAdd: vi.fn(async () => true),
    onMinutesChange: vi.fn(async () => true),
    onDelete: vi.fn(),
    onClean: vi.fn(async () => "The check folder is removed."),
  };
  await show([]);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

describe("required checks", () => {
  it("starts empty and says that the commands run without asking", () => {
    expect(listed()).toEqual([]);
    expect(add().disabled).toBe(true);
    expect(newMinutes().value).toBe("30");
    expect(container.textContent).toContain("without asking");
    expect(container.textContent).not.toContain("Clean check folder");
  });

  it("adds a command with its time limit and clears the field", async () => {
    await type(command(), "npm test");
    await type(newMinutes(), "45");
    await act(async () => add().click());
    expect(props.onAdd).toHaveBeenCalledWith(harbor, "npm test", 45);
    expect(command().value).toBe("");
    expect(newMinutes().value).toBe("30");
  });

  it("keeps the text when the command is refused", async () => {
    props.onAdd = vi.fn(async () => false);
    await show([]);
    await type(command(), "a && b");
    await press(command(), "Enter");
    expect(props.onAdd).toHaveBeenCalledWith(harbor, "a && b", 30);
    expect(command().value).toBe("a && b");
  });

  it("does not add with a time limit that is not between 1 and 1440 minutes", async () => {
    await type(command(), "npm test");
    for (const minutes of ["", "0", "1441", "1.5"]) {
      await type(newMinutes(), minutes);
      expect(add().disabled).toBe(true);
      expect(newMinutes().getAttribute("aria-invalid")).toBe("true");
    }
  });

  it("lists only the checks of its own project", async () => {
    await show([npmTest, { ...npmTest, id: "c2", projectId: "p2", command: "make" }]);
    expect(listed()).toEqual(["npm test"]);
    await act(async () =>
      find<HTMLButtonElement>('button[aria-label="Delete required check npm test from harbor"]').click(),
    );
    expect(props.onDelete).toHaveBeenCalledWith(harbor, npmTest);
  });

  it("changes a time limit with Enter and puts a wrong one back", async () => {
    await show([npmTest]);
    await type(savedMinutes(), "60");
    await press(savedMinutes(), "Enter");
    expect(props.onMinutesChange).toHaveBeenCalledWith(harbor, npmTest, 60);
    await type(savedMinutes(), "0");
    await press(savedMinutes(), "Enter");
    expect(props.onMinutesChange).toHaveBeenCalledTimes(1);
    expect(savedMinutes().value).toBe("30");
  });

  it("offers no more than five", async () => {
    await show([1, 2, 3, 4, 5].map((n) => ({ ...npmTest, id: `c${n}`, command: `check ${n}` })));
    expect(container.querySelector('input[aria-label="harbor required check to add"]')).toBeNull();
    expect(container.textContent).toContain("the most a project can have");
  });

  it("cleans the check folder and says what happened", async () => {
    await show([npmTest]);
    await act(async () => find<HTMLButtonElement>('button[aria-label="Clean the check folder of harbor"]').click());
    expect(props.onClean).toHaveBeenCalledWith(harbor);
    expect(find('[role="status"]').textContent).toBe("The check folder is removed.");
  });
});
