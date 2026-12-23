import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";

import type { AgentKind, AgentStatus, AgentStatusView } from "@contract";

import { AgentCommand } from "./SettingsAgents";
import { checkAgent, errorText, settings } from "./ipc";
import {
  agentCopy,
  agentStatusChip,
  agentTitle,
  limitedAgents,
  type SettingsSection,
  type StatusChipView,
} from "./settingsState";

const doneChip: StatusChipView = { label: "Done", tone: "accent" };
const toDoChip: StatusChipView = { label: "To do", tone: "muted" };

async function assistantAgent(): Promise<AgentKind> {
  return (await settings()).assistantAgent ?? "devin";
}

async function checkOne(agent: AgentKind): Promise<AgentStatusView> {
  try {
    return await checkAgent(agent);
  } catch (cause: unknown) {
    return { agent, status: "checkFailed", detail: errorText(cause), models: [] };
  }
}

function useAssistantCheck() {
  const [agent, setAgent] = useState<AgentKind | null>(null);
  const [status, setStatus] = useState<AgentStatusView | null>(null);
  const running = useRef(false);
  const live = useRef(false);

  const check = useCallback(async () => {
    if (running.current) {
      return;
    }
    running.current = true;
    setStatus(null);
    const show = (next: AgentKind) => {
      if (live.current) {
        setAgent(next);
      }
    };
    const asked = await assistantAgent().catch((): AgentKind => "devin");
    show(asked);
    let checked = await checkOne(asked);
    const settled = await assistantAgent().catch(() => asked);
    if (settled !== asked) {
      show(settled);
      checked = await checkOne(settled);
    }
    running.current = false;
    if (live.current) {
      setStatus(checked);
    }
  }, []);

  useEffect(() => {
    live.current = true;
    void check();
    return () => {
      live.current = false;
    };
  }, [check]);

  return { agent, status, check };
}

function nextStepAdvice(status: AgentStatus): string | null {
  switch (status) {
    case "needsSignIn":
      return "When you are signed in, check again here.";
    case "notInstalled":
      return "When it is installed, check again here.";
    case "checkFailed":
    case "unknown":
      return "You can go on with the next steps.";
    case "signedIn":
      return null;
  }
}

function Step({
  number,
  title,
  chip,
  done,
  sentence,
  action,
  children,
}: {
  number: number;
  title: string;
  chip: StatusChipView;
  done: boolean;
  sentence: string;
  action?: ReactNode;
  children?: ReactNode;
}) {
  return (
    <li className="first-step">
      <span className={done ? "first-step-mark done" : "first-step-mark"} aria-hidden="true">
        {done ? (
          <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <path d="m2.5 6.5 2.5 2.5 4.5-5.5" />
          </svg>
        ) : (
          number
        )}
      </span>
      <div className="first-step-main">
        <div className="first-step-title">
          <h2>{title}</h2>
          <span className={`status-chip ${chip.tone}`} role="status">
            <span className="status-dot" />
            {chip.label}
          </span>
        </div>
        <p>{sentence}</p>
        {children}
      </div>
      {action && <div className="first-step-action">{action}</div>}
    </li>
  );
}

interface FirstStartProps {
  projectName: string | null;
  onOpenSettings: (section: SettingsSection) => void;
  onWriteTask: () => void;
}

export function FirstStart({ projectName, onOpenSettings, onWriteTask }: FirstStartProps) {
  const { agent, status, check } = useAssistantCheck();
  const heading = useRef<HTMLHeadingElement>(null);
  const checking = status === null;
  const signedIn = status?.status === "signedIn";
  const hasProject = projectName !== null;
  const name = agent ? agentTitle(agent) : "your agent";
  const others = limitedAgents.filter((other) => other !== agent).map(agentTitle).join(" or ");

  useEffect(() => {
    if (document.activeElement === document.body) {
      heading.current?.focus();
    }
  }, []);

  return (
    <section className="first-start" aria-labelledby="first-start-title">
      <h1 id="first-start-title" ref={heading} tabIndex={-1}>
        Welcome to crewdeck
      </h1>
      <p className="first-start-intro">
        Tell one assistant what you need, and its crew of coding agents does the work in your projects.
      </p>
      <ol>
        <Step
          number={1}
          title={`Sign in to ${name}`}
          chip={signedIn ? doneChip : agentStatusChip(agent ?? "devin", status?.status ?? null, checking)}
          done={signedIn}
          sentence={
            !agent
              ? "The assistant and new projects use one agent."
              : signedIn
                ? agentCopy(agent, status, checking).sentence
                : `The assistant and new projects use ${name}. To use ${others} instead, choose it in Agent settings.`
          }
        >
          {agent && status && !signedIn && (
            <>
              <p>
                {status.status === "unknown"
                  ? `crewdeck cannot tell whether ${name} is signed in.`
                  : agentCopy(agent, status, checking).sentence}
              </p>
              <AgentCommand status={status} onCopy={(command) => void navigator.clipboard.writeText(command)} />
              <p>{nextStepAdvice(status.status)}</p>
            </>
          )}
          {!signedIn && (
            <div className="first-step-choices">
              <button type="button" className="btn secondary small" aria-disabled={checking} onClick={() => void check()}>
                Check again
              </button>
              <button type="button" className="btn ghost small" onClick={() => onOpenSettings("agents")}>
                Agent settings
              </button>
            </div>
          )}
        </Step>
        <Step
          number={2}
          title="Add a project"
          chip={hasProject ? doneChip : toDoChip}
          done={hasProject}
          sentence={hasProject ? projectName : "A project is a git repository in a folder on this computer."}
          action={
            !hasProject && (
              <button type="button" className="btn primary" onClick={() => onOpenSettings("projects")}>
                Add a project
              </button>
            )
          }
        />
        <Step
          number={3}
          title="Give the first task"
          chip={toDoChip}
          done={false}
          sentence={
            hasProject
              ? "Say what you want in the message box below."
              : "The message box appears here once you have a project."
          }
          action={
            hasProject && (
              <button type="button" className="btn primary" onClick={onWriteTask}>
                Write a task
              </button>
            )
          }
        />
      </ol>
    </section>
  );
}
