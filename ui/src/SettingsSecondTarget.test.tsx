// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Project, SecondTarget } from "@contract";

import { ProjectSecondTarget, type SecondTargetProps } from "./SettingsSecondTarget";

const harbor = { id: "p1", name: "harbor" } as Project;
const saved: SecondTarget = {
  projectId: "p1",
  branch: "test/integration",
  firstDraft: false,
  firstLabel: "bug",
  firstAssignee: null,
};

let container: HTMLDivElement;
let root: Root;
let props: SecondTargetProps;

async function show(targets: SecondTarget[]) {
  props = { ...props, targets };
  await act(async () => root.render(<ProjectSecondTarget project={harbor} error={null} {...props} />));
}

const input = (label: string) => container.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)!;
const branch = () => input("harbor second target branch");
const label = () => input("Label of the first pull request of harbor");
const assignee = () => input("Assignee of the first pull request of harbor");
const button = (name: string) => container.querySelector<HTMLButtonElement>(`button[aria-label="${name}"]`)!;
const save = () => button("Save the second target of harbor");
const turnOff = () => button("Turn off the second target of harbor");
const draft = () => button("harbor opens the first pull request as a draft");

async function type(field: HTMLInputElement, text: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(field, text);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  props = { targets: [], onSave: vi.fn(async () => true), onRemove: vi.fn(async () => true) };
  await show([]);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

describe("second target", () => {
  it("asks only for the branch until one is typed", async () => {
    expect(container.textContent).toContain("Also open a pull request to");
    expect(save().disabled).toBe(true);
    expect(turnOff()).toBeNull();
    expect(label()).toBeNull();

    await type(branch(), "test/integration");
    expect(save().disabled).toBe(false);
    expect(draft().getAttribute("aria-checked")).toBe("true");
  });

  it("saves the branch with the draft, label and assignee of the first pull request", async () => {
    await type(branch(), " test/integration ");
    await type(label(), "bug");
    await type(assignee(), "  ");
    await act(async () => draft().click());
    await act(async () => save().click());
    expect(props.onSave).toHaveBeenCalledExactlyOnceWith(harbor, {
      branch: "test/integration",
      firstDraft: false,
      firstLabel: "bug",
      firstAssignee: null,
    });
  });

  it("keeps what was typed when saving is refused", async () => {
    props.onSave = vi.fn(async () => false);
    await show([]);
    await type(branch(), "tset");
    await act(async () => save().click());
    expect(branch().value).toBe("tset");
    expect(save().disabled).toBe(false);
  });

  it("shows the saved target, saves only a change and can be turned off", async () => {
    await show([{ ...saved, projectId: "p2", branch: "other" }, saved]);
    expect(branch().value).toBe("test/integration");
    expect(label().value).toBe("bug");
    expect(draft().getAttribute("aria-checked")).toBe("false");
    expect(save().disabled).toBe(true);

    await type(assignee(), "@me");
    expect(save().disabled).toBe(false);
    await act(async () => turnOff().click());
    expect(props.onRemove).toHaveBeenCalledExactlyOnceWith(harbor);
    await show([]);
    expect(branch().value).toBe("");
  });
});
