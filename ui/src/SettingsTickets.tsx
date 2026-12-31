import { useEffect, useState } from "react";

import type { CodeHostView, Project, TicketSettings } from "@contract";

import { SwitchControl } from "./SettingsControls";

export interface TicketsProps {
  settings: TicketSettings[];
  hosts: CodeHostView[];
  onSave: (project: Project, address: string, sendComments: boolean) => Promise<boolean>;
  onRemove: (project: Project) => Promise<boolean>;
}

function addressOf(saved: TicketSettings | null): string {
  return saved ? `${saved.organization}/${saved.azureProject}` : "";
}

export function ProjectTickets({
  project,
  error,
  settings,
  hosts,
  onSave,
  onRemove,
}: TicketsProps & { project: Project; error: string | null }) {
  const saved = settings.find((entry) => entry.projectId === project.id) ?? null;
  const savedAddress = addressOf(saved);
  const [address, setAddress] = useState(savedAddress);
  const [busy, setBusy] = useState(false);
  useEffect(() => setAddress(savedAddress), [savedAddress]);
  const organization = hosts.find((host) => host.kind === "azureDevOps") ?? null;
  if (!organization && !saved) {
    return null;
  }
  const typed = address.trim();
  const ready = !busy && typed !== "" && typed !== savedAddress;
  const run = (work: Promise<boolean>) => {
    setBusy(true);
    void work.finally(() => setBusy(false));
  };
  const save = () => {
    if (ready) {
      run(onSave(project, typed, saved?.sendComments ?? false));
    }
  };
  return (
    <div className="project-tickets">
      <span className="control-label">Azure DevOps tickets</span>
      <div className="project-review-help">
        Name a ticket of this Azure DevOps project in a message, such as ticket 4312. The assistant and the crewmates
        can then read it. crewdeck sends what goes back to the ticket, and agents never see the access token, which
        also needs the scope Work Items: Read &amp; write.
      </div>
      <div className="remembered-add">
        <input
          className="settings-input mono"
          value={address}
          placeholder={`${organization?.address ?? "dev.azure.com/my-organization"}/my-project`}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          aria-label={`${project.name} Azure DevOps project`}
          onChange={(event) => setAddress(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              save();
            }
          }}
        />
        {saved && (
          <button
            type="button"
            className="btn ghost small"
            disabled={busy}
            aria-label={`Turn off the tickets of ${project.name}`}
            onClick={() => run(onRemove(project))}
          >
            Turn off
          </button>
        )}
        <button
          type="button"
          className="btn secondary small"
          disabled={!ready}
          aria-label={`Save the Azure DevOps project of ${project.name}`}
          onClick={save}
        >
          Save
        </button>
      </div>
      {error && <div className="settings-error">{error}</div>}
      {saved && (
        <>
          <div className="project-review">
            <div className="project-review-field">
              <span className="control-label">Send comments by itself</span>
              <SwitchControl
                label={`${project.name} sends ticket comments by itself`}
                on={saved.sendComments}
                onChange={(on) => {
                  if (!busy) {
                    run(onSave(project, savedAddress, on));
                  }
                }}
              />
            </div>
          </div>
          <div className="project-review-help">
            {saved.sendComments
              ? "A comment on the task's own ticket goes without a card. Any other comment, a state change and a new work item always ask with a card that shows what will be sent."
              : "Every comment, state change and new work item asks with a card that shows what will be sent."}
          </div>
        </>
      )}
    </div>
  );
}
