import { type FormEvent, useState } from "react";

import type { Hook, HookEvent, HookKind, Project } from "@contract";

import {
  addHookCopy,
  draftIsReady,
  emptyHookDraft,
  type HookDraft,
  hookEvents,
  hookInput,
  hookKinds,
  hookSentence,
  hooksIntro,
  pausedNote,
  runsProgram,
  runWords,
} from "./hooksState";
import { SettingsRow, SettingsSelect, SwitchControl } from "./SettingsControls";
import { useBusyAction } from "./useBusyAction";
import type { HookActions } from "./useHooks";

export function HookRow({ hook, projects, actions }: { hook: Hook; projects: Project[]; actions: HookActions }) {
  const [deleting, setDeleting] = useState(false);
  const { busy, error, setError, run } = useBusyAction();
  const keep = () => {
    setError(null);
    setDeleting(false);
  };
  return (
    <SettingsRow
      title={<span className="hook-title">{hook.name}</span>}
      sentence={hookSentence(hook, projects)}
      error={error}
      control={
        deleting ? (
          <>
            <button type="button" className="btn ghost" disabled={busy} onClick={keep}>
              Keep
            </button>
            <button
              type="button"
              className="btn danger"
              disabled={busy}
              onClick={() => run(() => actions.remove(hook.id), keep)}
            >
              {busy ? "Deleting..." : "Delete"}
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="btn ghost"
              aria-label={`Delete ${hook.name}`}
              onClick={() => setDeleting(true)}
            >
              Delete
            </button>
            <SwitchControl
              label={`${hook.name} hook`}
              on={hook.enabled}
              onChange={(on) => run(() => actions.setEnabled(hook.id, on), keep)}
            />
          </>
        )
      }
    >
      {hook.command && <div className="hook-command mono">{hook.command.join(" ")}</div>}
      {hook.pausedReason && <div className="hook-note">{pausedNote(hook.pausedReason)}</div>}
      {hook.keyProblem && <div className="hook-note">{hook.keyProblem}</div>}
      {hook.runs.length > 0 && (
        <ul className="hook-runs" aria-label={`Last runs of ${hook.name}`}>
          {hook.runs.map((last) => (
            <li key={last.id} className={last.succeeded === false ? "failed" : undefined}>
              {runWords(last, hook.kind)}
            </li>
          ))}
        </ul>
      )}
    </SettingsRow>
  );
}

function EventChoices({ chosen, onChange }: { chosen: HookEvent[]; onChange: (events: HookEvent[]) => void }) {
  return (
    <div className="hook-events" role="group" aria-label="Tell it when">
      <span className="control-label">Tell it when</span>
      {hookEvents.map(({ value, label }) => (
        <label key={value} className="hook-event">
          <input
            type="checkbox"
            checked={chosen.includes(value)}
            onChange={(event) =>
              onChange(event.target.checked ? [...chosen, value] : chosen.filter((other) => other !== value))
            }
          />
          {label}
        </label>
      ))}
    </div>
  );
}

function ProgramFields({ draft, onChange }: { draft: HookDraft; onChange: (part: Partial<HookDraft>) => void }) {
  return (
    <div className="hook-program">
      <input
        className="settings-input mono"
        value={draft.program}
        placeholder="Full path of the program"
        spellCheck={false}
        aria-label="New hook program"
        onChange={(event) => onChange({ program: event.target.value })}
      />
      <textarea
        className="settings-input hook-options mono"
        rows={2}
        value={draft.options}
        placeholder="Its options, one on each line (you can leave this empty)"
        spellCheck={false}
        aria-label="New hook options"
        onChange={(event) => onChange({ options: event.target.value })}
      />
    </div>
  );
}

interface NewKey {
  name: string;
  value: string;
}

function SigningKeyNote({ signingKey, onDone }: { signingKey: NewKey; onDone: () => void }) {
  const [copied, setCopied] = useState(false);
  const { error, run } = useBusyAction();
  const copy = () =>
    run(
      () => navigator.clipboard.writeText(signingKey.value),
      () => setCopied(true),
    );
  return (
    <div className="hook-key" role="status">
      <div>
        Signing key of {signingKey.name}. Copy it into your service now: crewdeck does not show it again.
      </div>
      <div className="hook-key-line">
        <code className="hook-key-value">{signingKey.value}</code>
        <button type="button" className="btn primary" onClick={copy}>
          {copied ? "Copied" : "Copy"}
        </button>
        <button type="button" className="btn ghost" onClick={onDone}>
          Done
        </button>
      </div>
      {error && <div className="settings-error">{error}</div>}
    </div>
  );
}

export function AddHookRow({ projects, actions }: { projects: Project[]; actions: HookActions }) {
  const [draft, setDraft] = useState(emptyHookDraft);
  const [signingKey, setSigningKey] = useState<NewKey | null>(null);
  const { busy, error, run } = useBusyAction();
  const change = (part: Partial<HookDraft>) => setDraft((old) => ({ ...old, ...part }));
  const projectId = projects.some((project) => project.id === draft.projectId) ? draft.projectId : null;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const name = draft.name.trim();
    run(
      async () => {
        const value = await actions.add(hookInput({ ...draft, projectId }));
        if (value) {
          setSigningKey({ name, value });
        }
      },
      () => setDraft({ ...emptyHookDraft, kind: draft.kind }),
    );
  };
  return (
    <SettingsRow title={addHookCopy.title} sentence={addHookCopy.sentence}>
      {signingKey && <SigningKeyNote key={signingKey.value} signingKey={signingKey} onDone={() => setSigningKey(null)} />}
      <form className="hook-form" aria-label="New hook" onSubmit={submit}>
        <div className="hook-fields">
          <SettingsSelect
            value={draft.kind}
            ariaLabel="New hook kind"
            onChange={(kind) => change({ kind: kind as HookKind })}
          >
            {hookKinds.map(({ value, label }) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </SettingsSelect>
          <input
            className="settings-input"
            value={draft.name}
            placeholder="Name, such as Team channel"
            aria-label="New hook name"
            onChange={(event) => change({ name: event.target.value })}
          />
          <SettingsSelect
            value={projectId ?? ""}
            ariaLabel="New hook project"
            onChange={(value) => change({ projectId: value || null })}
          >
            <option value="">All projects</option>
            {projects.map((project) => (
              <option key={project.id} value={project.id}>
                {project.name}
              </option>
            ))}
          </SettingsSelect>
        </div>
        {runsProgram(draft.kind) ? (
          <ProgramFields draft={draft} onChange={change} />
        ) : (
          <input
            type="password"
            className="settings-input"
            value={draft.address}
            placeholder="Paste the address, https://..."
            autoComplete="new-password"
            spellCheck={false}
            aria-label="New hook address"
            onChange={(event) => change({ address: event.target.value })}
          />
        )}
        {draft.kind !== "beforeStart" && (
          <EventChoices chosen={draft.events} onChange={(events) => change({ events })} />
        )}
        <div className="hook-form-end">
          <span className="hook-help">{hookKinds.find(({ value }) => value === draft.kind)?.help}</span>
          <button type="submit" className="btn primary" disabled={busy || !draftIsReady(draft)}>
            {busy ? "Adding..." : "Add"}
          </button>
        </div>
        {error && <div className="settings-error">{error}</div>}
      </form>
    </SettingsRow>
  );
}

export function HooksSection({ projects, actions }: { projects: Project[]; actions: HookActions }) {
  const { list, error } = actions;
  return (
    <>
      <p className="settings-intro">{hooksIntro}</p>
      {error && <div className="settings-error">{error}</div>}
      {list?.length === 0 && <div className="settings-row quiet-row">No hooks yet</div>}
      {list?.map((hook) => (
        <HookRow key={hook.id} hook={hook} projects={projects} actions={actions} />
      ))}
      <AddHookRow projects={projects} actions={actions} />
    </>
  );
}
