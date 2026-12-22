import { describe, expect, it } from "vitest";

import {
  agentStatusChip,
  clearProjectRemove,
  confirmProjectRemove,
  escapeAction,
  failProjectRemove,
  filterSettings,
  modelChoices,
  modelPickerDisabled,
  initialSettingsUiState,
  selectSection,
  setSettingsQuery,
  settingRowSpecs,
  shouldRunAgentChecks,
  statusChip,
  type SettingRowSpec,
} from "./settingsState";

const rows: SettingRowSpec[] = [
  {
    id: "crew",
    section: "general",
    title: "Crew actions",
    sentence: "Ask first stops each command and edit.",
    keywords: ["permission"],
  },
  {
    id: "project",
    section: "projects",
    title: "crewdeck",
    sentence: "/repos/crewdeck",
    keywords: ["folder", "git"],
  },
  {
    id: "claude-model",
    section: "agents",
    title: "Claude",
    sentence: "Choose the model Claude uses.",
    keywords: ["model"],
  },
];

describe("setting row specs", () => {
  it("includes project rows and the key row only in API-key mode", () => {
    const project = { id: "p1", name: "crewdeck", repoPath: "/repos/crewdeck", care: "default" as const, workerLocation: "local" as const, reviewerModel: null, createdAtMs: 1 };
    const input = { projects: [project], statuses: null, checking: false };
    const ids = settingRowSpecs({ ...input, claudeSignIn: "apiKey" }).map((row) => row.id);
    expect(ids).toContain("project-p1");
    expect(ids).toContain("agent-devin");
    expect(ids).toContain("agent-claude");
    expect(ids).toContain("agent-codex");
    expect(ids).toContain("anthropic-key");
    expect(settingRowSpecs({ ...input, claudeSignIn: "subscription" }).map((row) => row.id)).not.toContain(
      "anthropic-key",
    );
  });
});

describe("settings section state", () => {
  it("selects sections and keeps the section while searching", () => {
    expect(selectSection(initialSettingsUiState, "projects").section).toBe("projects");
    expect(selectSection(initialSettingsUiState, "agents").section).toBe("agents");
    expect(setSettingsQuery(initialSettingsUiState, "model").query).toBe("model");
    expect(setSettingsQuery({ section: "projects", query: "model" }, "").section).toBe("projects");
  });
});

describe("settings search", () => {
  it("filters and groups rows across sections", () => {
    const groups = filterSettings(rows, "MODEL");
    expect(groups).toHaveLength(1);
    expect(groups[0].section).toBe("agents");
    expect(groups[0].rows.map((row) => row.id)).toEqual(["claude-model"]);
  });

  it("matches sentences and keywords without case", () => {
    expect(filterSettings(rows, "repos")[0].rows[0].id).toBe("project");
    expect(filterSettings(rows, "permission")[0].rows[0].id).toBe("crew");
  });

  it("returns no groups for no match and for a cleared query", () => {
    expect(filterSettings(rows, "nothing here")).toEqual([]);
    expect(filterSettings(rows, "  ")).toEqual([]);
  });
});

describe("settings escape", () => {
  it("closes the key editor before the page", () => {
    expect(escapeAction(true)).toBe("close-editor");
    expect(escapeAction(false)).toBe("close-settings");
  });
});

describe("agent status chips", () => {
  it("maps every status and checking", () => {
    expect(statusChip("signedIn", false)).toEqual({ label: "Signed in", tone: "accent" });
    expect(statusChip("needsSignIn", false)).toEqual({ label: "Needs sign-in", tone: "hot" });
    expect(statusChip("notInstalled", false)).toEqual({ label: "Not installed", tone: "faint" });
    expect(statusChip("checkFailed", false)).toEqual({ label: "Couldn't check", tone: "danger" });
    expect(statusChip("unknown", false)).toEqual({ label: "Unknown", tone: "faint" });
    expect(statusChip("signedIn", true)).toEqual({ label: "Checking...", tone: "muted" });
    expect(statusChip(null, false)).toEqual({ label: "Checking...", tone: "muted" });
  });

  it("uses the exact signed-out label only for Devin", () => {
    expect(agentStatusChip("devin", "needsSignIn", false)).toEqual({ label: "Not signed in", tone: "hot" });
    expect(agentStatusChip("claude", "needsSignIn", false)).toEqual({ label: "Needs sign-in", tone: "hot" });
    expect(agentStatusChip("devin", "needsSignIn", true)).toEqual({ label: "Checking...", tone: "muted" });
  });
});

describe("model choices", () => {
  it("puts the default first and includes offered models", () => {
    expect(
      modelChoices("alpha", [
        { id: "alpha", name: "Alpha", description: "First" },
        { id: "beta", name: "Beta" },
      ], true),
    ).toEqual([
      { value: null, label: "Agent default" },
      { value: "alpha", label: "Alpha", description: "First" },
      { value: "beta", label: "Beta", description: undefined },
    ]);
  });

  it("keeps a saved model that is not offered now", () => {
    const choices = modelChoices("old", [{ id: "new", name: "New" }], true);
    expect(choices.at(-1)).toEqual({ value: "old", label: "old (not offered now)" });
  });

  it("does not call a saved model not offered before a check has returned", () => {
    expect(modelChoices("sonnet", [], false)).toEqual([
      { value: null, label: "Agent default" },
      { value: "sonnet", label: "sonnet" },
    ]);
  });

  it("lets the user pick an offered model while sign-in is unknown", () => {
    const unknown = {
      agent: "codex" as const,
      status: "unknown" as const,
      detail: "Unknown - open a session to check",
      models: [{ id: "alpha", name: "Alpha" }],
      signInCommand: null,
    };
    expect(modelPickerDisabled(unknown, false, null)).toBe(false);
    expect(modelPickerDisabled({ ...unknown, models: [] }, false, null)).toBe(true);
    expect(modelPickerDisabled({ ...unknown, models: [] }, false, "alpha")).toBe(false);
    expect(modelPickerDisabled(unknown, true, "alpha")).toBe(true);
    expect(modelPickerDisabled(null, false, null)).toBe(true);
  });
});

describe("project removal and one-check rule", () => {
  it("tracks the inline project confirmation", () => {
    expect(confirmProjectRemove("p1")).toEqual({ confirmingId: "p1", error: null });
    expect(clearProjectRemove()).toEqual({ confirmingId: null, error: null });
  });

  it("keeps a refused remove error only while that project is still being confirmed", () => {
    const refused = failProjectRemove(confirmProjectRemove("p1"), "p1", "this project has open tasks");
    expect(refused).toEqual({ confirmingId: "p1", error: "this project has open tasks" });
    expect(confirmProjectRemove("p2")).toEqual({ confirmingId: "p2", error: null });
    expect(failProjectRemove(clearProjectRemove(), "p1", "late")).toEqual(clearProjectRemove());
    expect(failProjectRemove(confirmProjectRemove("p2"), "p1", "late")).toEqual(confirmProjectRemove("p2"));
  });

  it("runs checks once per settings visit only when agents are visible", () => {
    expect(shouldRunAgentChecks({ modelsVisible: true, started: false, running: false })).toBe(true);
    expect(shouldRunAgentChecks({ modelsVisible: false, started: false, running: false })).toBe(false);
    expect(shouldRunAgentChecks({ modelsVisible: true, started: true, running: false })).toBe(false);
    expect(shouldRunAgentChecks({ modelsVisible: true, started: false, running: true })).toBe(false);
  });
});
