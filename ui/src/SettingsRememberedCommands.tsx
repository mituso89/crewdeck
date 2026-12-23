import { useState } from "react";

import type { Project, RememberedCommand } from "@contract";

import { rememberedCommandsUse, rememberedPower } from "./rememberedCommands";

export interface RememberedCommandsProps {
  commands: RememberedCommand[];
  onRemember: (project: Project, command: string) => Promise<boolean>;
  onForget: (project: Project, command: string) => void;
}

export function ProjectRememberedCommands({
  project,
  commands,
  onRemember,
  onForget,
}: RememberedCommandsProps & { project: Project }) {
  const [draft, setDraft] = useState("");
  const own = commands.filter((entry) => entry.projectId === project.id);
  const add = () => {
    if (draft === "") {
      return;
    }
    void onRemember(project, draft).then((saved) => {
      if (saved) {
        setDraft("");
      }
    });
  };
  return (
    <div className="remembered-commands">
      <span className="control-label">Remembered commands</span>
      <div className="project-review-help">
        {rememberedCommandsUse(project)} {rememberedPower}
      </div>
      {own.length > 0 && (
        <ul className="remembered-list" aria-label={`${project.name} remembered commands`}>
          {own.map(({ command }) => (
            <li key={command}>
              <code className="command-pill">{command}</code>
              <button
                type="button"
                className="btn ghost small"
                aria-label={`Delete ${command} from ${project.name}`}
                onClick={() => onForget(project, command)}
              >
                Delete
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="remembered-add">
        <input
          className="settings-input mono"
          value={draft}
          placeholder="Exact command"
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          aria-label={`${project.name} command to remember`}
          onChange={(event) => setDraft(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              add();
            }
          }}
        />
        <button
          type="button"
          className="btn secondary small"
          disabled={draft === ""}
          aria-label={`Remember this command for ${project.name}`}
          onClick={add}
        >
          Add
        </button>
      </div>
    </div>
  );
}
