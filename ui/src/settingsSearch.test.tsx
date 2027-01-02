import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { AgentStatusView, KeyState, Project } from "@contract";

import { AgentRow, AgentsSection } from "./SettingsAgents";
import { ComputersSection } from "./SettingsComputers";
import { GeneralSection } from "./SettingsGeneral";
import { ProjectRow, ProjectsSection, type ProjectReviewProps } from "./SettingsProjects";
import { computerRowSpecs } from "./computers";
import {
  clearProjectRemove,
  confirmProjectRemove,
  failProjectRemove,
  filterSettings,
  settingRowSpecs,
  type ProjectRemoveState,
  type SettingRowSpec,
} from "./settingsState";
import type { ComputerActions } from "./useComputers";

const noop = () => {};
const computers: ComputerActions = {
  list: [],
  names: [],
  error: null,
  add: async () => null,
  check: async () => {},
  remove: async () => {},
  setCopy: async () => {},
  takeOver: async () => {},
  chooseFolder: async () => {},
  cloneProject: async () => {},
  goOnWithout: async () => {},
};

const project: Project = { id: "p1", name: "harbor", repoPath: "/repos/harbor", care: "default", reviewerModel: null, claudeBuilderModel: null, workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "devin", createdAtMs: 1 };

const review: ProjectReviewProps = {
  crewModels: [{ agent: "devin", model: "swe-2" }],
  reviewer: "devin",
  reviewerStatus: null,
  checking: false,
  settingError: null,
  onCareChange: noop,
  onReviewerModelChange: noop, onShareCardsChange: () => {}, onFinishModeChange: noop,
  onBuilderModelChange: noop,
};

const statuses: AgentStatusView[] = [
  { agent: "devin", status: "signedIn", detail: null, models: [], signInCommand: null, programPath: "/home/u/.local/bin/devin" },
  {
    agent: "claude",
    status: "checkFailed",
    detail: "the agent check did not finish",
    models: [],
    signInCommand: null,
  },
  { agent: "codex", status: "notInstalled", detail: "Node.js not found - install it from https://nodejs.org", models: [], signInCommand: null },
];

function decode(text: string): string {
  return text
    .replace(/&#x27;/g, "'")
    .replace(/&quot;/g, '"')
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&amp;/g, "&");
}

function rowTexts(markup: string, className: string): string[] {
  const pattern = new RegExp(`<div class="${className}[^"]*">(.*?)</div>`, "g");
  return [...markup.matchAll(pattern)].map((match) => decode(match[1].replace(/<[^>]*>/g, "")));
}

function renderAll(keyState: KeyState | null, offReason: string | null = null): string {
  return renderToStaticMarkup(
    <>
      <GeneralSection view={{ notifyCards: true, stayAwake: true, notificationProblem: "noService", insideWsl: true }} isHere={true} onSwitch={noop} />
      <ComputersSection view={{ letComputersIn: false }} offReason={offReason} onSwitch={noop} actions={computers} />
      <ProjectsSection
        shared={{ cards: [], creating: null, removing: null, error: null, onRemove: () => {} }}
        projects={[project]}
        removeState={clearProjectRemove()}
        review={review}
        statuses={statuses}
        onProjectAgentChange={noop}
        onConfirmRemove={noop}
        onCancelRemove={noop}
        onRemoveProject={noop}
        onWorkerLocationChange={noop}
        adding={{ computer: null, onAdd: async () => {}, onFailedLater: noop }}
        runsOn={{ computer: null, onChanged: noop, onFailedLater: noop }}
      />
      <AgentsSection
        seats={{ assistantAgent: "devin", reviewerAgent: null, onAssistantChange: noop, onReviewerChange: noop }}
        statuses={statuses}
        checking={false}
        keyState={keyState}
        keyError={null}
        onCopyCommand={noop}
        onRemoveKey={noop}
      />
    </>,
  );
}

function specsFor(anthropicKey: KeyState | null, offReason: string | null = null): SettingRowSpec[] {
  return [
    ...settingRowSpecs({ sharedCards: [], projects: [project], anthropicKey, statuses, checking: false, assistantAgent: "devin" }),
    ...computerRowSpecs([], offReason),
  ];
}

function matchingIds(specs: SettingRowSpec[], query: string): string[] {
  return filterSettings(specs, query).flatMap((group) => group.rows.map((row) => row.id));
}

describe("find a setting", () => {
  it("indexes exactly the titles and sentences the rows show", () => {
    for (const [keyState, offReason] of [
      [null, null],
      ["saved", null],
      ["saved", "remote access is turned off on this computer"],
    ] as const) {
      const markup = renderAll(keyState, offReason);
      const specs = specsFor(keyState, offReason);
      const sentences = rowTexts(markup, "settings-row-sentence");
      const titles = rowTexts(markup, "settings-row-title");
      expect(sentences.sort()).toEqual(specs.map((spec) => spec.sentence).sort());
      for (const spec of specs) {
        expect(titles.some((title) => title.startsWith(spec.title))).toBe(true);
      }
    }
  });

  it("finds a row by any word visible in its sentence", () => {
    const specs = specsFor("saved");
    const sentences = rowTexts(renderAll("saved"), "settings-row-sentence");
    for (const spec of specs) {
      const sentence = sentences.find((text) => text === spec.sentence);
      expect(sentence).toBeDefined();
      for (const word of (sentence ?? "").split(/[^A-Za-z]+/).filter((part) => part.length > 3)) {
        expect(matchingIds(specs, word)).toContain(spec.id);
      }
    }
  });

  it("matches visible words and not hidden wording", () => {
    const specs = specsFor("saved");
    expect(matchingIds(specs, "approve")).toEqual(["crew-actions"]);
    expect(matchingIds(specs, "Node")).toContain("agent-codex");
    expect(matchingIds(specs, ".local/bin")).toContain("agent-devin");
    expect(matchingIds(specs, "nodejs.org")).toContain("agent-codex");
    expect(matchingIds(specs, "proves")).toEqual([]);
    expect(matchingIds(specs, "reviewer model")).toEqual(["project-p1"]);
    expect(matchingIds(specs, "model")).toEqual(["project-p1"]);

    const missingDevin: AgentStatusView = {
      agent: "devin",
      status: "notInstalled",
      detail: "devin was not found",
      models: [],
      signInCommand: null,
      installCommand: "curl -fsSL https://cli.devin.ai/install.sh | bash",
    };
    const devinSpecs = settingRowSpecs({
      sharedCards: [], projects: [project],
      anthropicKey: "saved",
      statuses: [missingDevin],
      checking: false,
      assistantAgent: "devin",
    });
    expect(matchingIds(devinSpecs, "curl -fsSL")).toContain("agent-devin");
  });
});

describe("agent row while checking", () => {
  const needsSignIn: AgentStatusView = {
    agent: "devin",
    status: "needsSignIn",
    detail: "the agent offers no models, so it is not signed in",
    models: [],
    signInCommand: "devin auth login",
  };

  function renderRow(checking: boolean): string {
    return renderToStaticMarkup(
      <AgentRow
        agent="devin"
        status={needsSignIn}
        checking={checking}
        onCopyCommand={noop}
      />,
    );
  }

  it("shows the sign-in help only after the check returns", () => {
    expect(renderRow(false)).toContain("devin auth login");
    const checking = renderRow(true);
    expect(checking).toContain("Checking sign-in and models...");
    expect(checking).not.toContain("devin auth login");
  });

  it("shows the program path and the install command after checks", () => {
    const signedIn = renderToStaticMarkup(
      <AgentRow
        agent="devin"
        status={{ ...needsSignIn, status: "signedIn", detail: null, signInCommand: null, programPath: "/home/u/.local/bin/devin" }}
        checking={false}
        onCopyCommand={noop}
      />,
    );
    expect(signedIn).toContain("/home/u/.local/bin/devin");

    const missing = renderToStaticMarkup(
      <AgentRow
        agent="devin"
        status={{
          agent: "devin",
          status: "notInstalled",
          detail: "devin was not found",
          models: [],
          signInCommand: null,
          installCommand: "curl -fsSL https://cli.devin.ai/install.sh | bash",
        }}
        checking={false}
        onCopyCommand={noop}
      />,
    );
    expect(missing).toContain("Install with:");
    expect(missing).toContain("curl -fsSL https://cli.devin.ai/install.sh | bash");

    const missingNode = renderToStaticMarkup(
      <AgentRow
        agent="codex"
        status={{
          agent: "codex",
          status: "notInstalled",
          detail: "Node.js not found - install it from https://nodejs.org",
          models: [],
          signInCommand: null,
          installCommand: null,
        }}
        checking={false}
        onCopyCommand={noop}
      />,
    );
    expect(missingNode).toContain("Node.js not found - install it from https://nodejs.org");
    expect(missingNode).not.toContain("Install with:");
  });
});

describe("agent shell confinement warning", () => {
  const sandboxed = "Codex builders run in a sandbox.";
  const notSandboxed = "Codex builders are not sandboxed on Windows by default.";
  const rulesWarning = "rules in your Codex configuration can run shell commands";
  const readsWarning = "Agent settings can approve reads or shell commands without asking crewdeck.";

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  function renderAgent(agent: "devin" | "claude" | "codex"): string {
    return renderToStaticMarkup(
      <AgentRow
        agent={agent}
        status={statuses.find((status) => status.agent === agent) ?? null}
        checking={false}
        onCopyCommand={noop}
      />,
    );
  }

  it.each([
    ["Linux x86_64", false],
    ["MacIntel", false],
    ["Win32", true],
  ])("says on %s whether Codex builders are sandboxed", (platform, windows) => {
    vi.stubGlobal("navigator", { platform, userAgent: "" });
    const codex = renderAgent("codex");
    expect(codex.includes(notSandboxed)).toBe(windows);
    expect(codex.includes(sandboxed)).toBe(!windows);
    expect(codex.toLowerCase()).toContain(rulesWarning.toLowerCase());
    for (const agent of ["devin", "claude"] as const) {
      const markup = renderAgent(agent);
      expect(markup).not.toContain("Codex builders");
      expect(markup.includes(readsWarning)).toBe(agent === "claude");
    }
  });
});

describe("project crew agent control", () => {
  it("shows the select, the chosen agent status, and no confinement warning", () => {
    const codexProject = { ...project, crewAgent: "codex" as const };
    const markup = renderToStaticMarkup(
      <ProjectRow
        project={codexProject}
        removeState={clearProjectRemove()}
        agentStatus={statuses.find((status) => status.agent === "codex") ?? null}
        onAgentChange={noop}
        onConfirm={noop}
        onCancel={noop}
        onRemove={noop}
        onWorkerLocationChange={noop}
        review={{ ...review, settingError: { projectId: project.id, message: "could not save" } }}
      />,
    );
    expect(markup).toContain('aria-label="harbor crew agent"');
    expect(markup).toContain("Crew agent");
    expect(markup).toContain("Node.js not found - install it from https://nodejs.org");
    expect(markup).not.toContain("not confined by crewdeck");
    expect(markup).toContain("could not save");
    expect(markup).toContain('<option value="codex" selected=""');
  });

  it("shows no confinement warning for a Claude project", () => {
    const claudeProject = { ...project, crewAgent: "claude" as const };
    const markup = renderToStaticMarkup(
      <ProjectRow
        project={claudeProject}
        removeState={clearProjectRemove()}
        agentStatus={statuses.find((status) => status.agent === "claude") ?? null}
        onAgentChange={noop}
        onConfirm={noop}
        onCancel={noop}
        onRemove={noop}
        onWorkerLocationChange={noop}
        review={review}
      />,
    );
    expect(markup).not.toContain("not confined by crewdeck");
  });
});

describe("refused project remove", () => {
  const refusal = "this project has open tasks; finish or cancel them first";

  function renderProject(removeState: ProjectRemoveState): string {
    return decode(
      renderToStaticMarkup(
        <ProjectRow
          project={project}
          removeState={removeState}
          agentStatus={statuses.find((status) => status.agent === project.crewAgent) ?? null}
          onAgentChange={noop}
          onConfirm={noop}
          onCancel={noop}
          onRemove={noop}
          onWorkerLocationChange={noop}
          review={review}
        />,
      ),
    );
  }

  it("shows the refusal under the confirm row and drops it after Keep or a new confirm", () => {
    const refused = failProjectRemove(confirmProjectRemove(project.id), project.id, refusal);
    expect(renderProject(refused)).toContain(refusal);
    expect(renderProject(clearProjectRemove())).not.toContain(refusal);
    expect(renderProject(confirmProjectRemove(project.id))).not.toContain(refusal);
  });
});

describe("worker location control", () => {
  it("offers Devin local and Devin cloud on each project row", () => {
    const markup = renderToStaticMarkup(
      <ProjectRow project={project} removeState={clearProjectRemove()} agentStatus={null} onAgentChange={noop} onConfirm={noop} onCancel={noop} onRemove={noop} onWorkerLocationChange={noop} review={review} />,
    );
    expect(markup).toContain('aria-label="harbor worker location"');
    expect(markup).toContain("Devin local");
    expect(markup).toContain("Devin cloud");
    expect(markup).toContain('value="local"');
  });

  it("states the cloud requirements plainly when cloud is selected", () => {
    const cloudProject: Project = { ...project, workerLocation: "cloud" };
    const markup = decode(renderToStaticMarkup(
      <ProjectRow project={cloudProject} removeState={clearProjectRemove()} agentStatus={null} onAgentChange={noop} onConfirm={noop} onCancel={noop} onRemove={noop} onWorkerLocationChange={noop} review={review} />,
    ));
    expect(markup).toContain("Cloud workers run in Devin's cloud");
    expect(markup).toContain("connected to your own Devin organization");
    expect(markup).toContain("the base branch must be pushed");
    expect(markup).toContain("Cloud workers act without crewdeck permission cards");
    expect(markup).not.toContain("/repos/harbor Cloud workers");
    expect(markup).toContain('</div><div class="settings-row-sentence">Cloud workers run in Devin');
  });

  it("keeps the plain path sentence for local workers", () => {
    const markup = decode(renderToStaticMarkup(
      <ProjectRow project={project} removeState={clearProjectRemove()} agentStatus={null} onAgentChange={noop} onConfirm={noop} onCancel={noop} onRemove={noop} onWorkerLocationChange={noop} review={review} />,
    ));
    expect(markup).toContain("/repos/harbor");
    expect(markup).not.toContain("Cloud workers run in Devin's cloud");
  });

  it("finds project rows by worker location keywords", () => {
    const specs = settingRowSpecs({ sharedCards: [], projects: [project], anthropicKey: null, statuses: null, checking: false, assistantAgent: null });
    const row = specs.find((spec) => spec.id === "project-p1");
    expect(row?.keywords).toContain("cloud");
    expect(filterSettings(specs, "cloud").some((group) => group.rows.some((match) => match.id === "project-p1"))).toBe(true);
  });
});
