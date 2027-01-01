import { type KeyboardEvent, type RefObject, useContext, useEffect, useRef, useState } from "react";

import type { Project } from "@contract";

import { OthersContext } from "./others";
import type { Announcement } from "./useMessageProject";
import { type ProjectLabel, projectLabel } from "./projectLabel";
import { ChevronDown } from "./SettingsControls";

export const MESSAGE_PROJECT_ID = "message-project";
const MENU_ID = "message-project-menu";
const optionId = (projectId: string) => `message-project-${projectId}`;

export function ProjectName({ label }: { label: ProjectLabel }) {
  return (
    <>
      <span className="project-name">{label.name}</span>
      {label.detail !== null && <span className="project-detail">({label.detail})</span>}
    </>
  );
}

const WAITS = "waiting for it to appear";

function ChosenName({ label, waits }: { label: ProjectLabel; waits: boolean }) {
  return (
    <span className="message-project-label" aria-hidden="true">
      <ProjectName label={label} />
      {waits && <span className="project-waits">{WAITS}</span>}
    </span>
  );
}

interface PickerProps {
  projects: Project[];
  project: Project;
  label: ProjectLabel;
  waits: boolean;
  field: RefObject<HTMLTextAreaElement | null>;
  onChoose: (projectId: string) => void;
}

function ProjectPicker({ projects, project, label, waits, field, onChoose }: PickerProps) {
  const computerOf = useContext(OthersContext).of;
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [activeId, setActiveId] = useState(project.id);
  const found = projects.findIndex((entry) => entry.id === activeId);
  const at = found >= 0 ? found : projects.findIndex((entry) => entry.id === project.id);
  const active = projects[at];

  useEffect(() => {
    if (open) {
      menu.current?.querySelector(".active")?.scrollIntoView?.({ block: "nearest" });
    }
  }, [open, active.id]);

  const show = () => {
    setActiveId(project.id);
    setOpen(true);
    button.current?.focus();
  };

  const choose = (projectId: string) => {
    setOpen(false);
    onChoose(projectId);
    field.current?.focus();
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.ctrlKey || event.metaKey || event.altKey) {
      return;
    }
    if (event.key !== "Escape" || open) {
      event.stopPropagation();
    }
    const last = projects.length - 1;
    const steps: Record<string, number> = {
      ArrowDown: Math.min(at + 1, last),
      ArrowUp: Math.max(at - 1, 0),
      Home: 0,
      End: last,
    };
    if (event.key in steps) {
      event.preventDefault();
      if (open) {
        setActiveId(projects[steps[event.key]].id);
      } else {
        show();
      }
    } else if (open && (event.key === "Enter" || event.key === " ")) {
      event.preventDefault();
      choose(active.id);
    } else if (open && event.key === "Escape") {
      event.preventDefault();
      setOpen(false);
    }
  };

  return (
    <>
      <button
        ref={button}
        type="button"
        className={open ? "message-project choice open" : "message-project choice"}
        title={label.full}
        role="combobox"
        aria-label="Project for this message"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={MENU_ID}
        aria-activedescendant={open ? optionId(active.id) : undefined}
        aria-describedby={MESSAGE_PROJECT_ID}
        onMouseDown={(event) => event.preventDefault()}
        onClick={() => (open ? setOpen(false) : show())}
        onBlur={() => setOpen(false)}
        onKeyDown={onKeyDown}
      >
        <ChosenName label={label} waits={waits} />
        <ChevronDown />
      </button>
      {open && (
        <div
          ref={menu}
          id={MENU_ID}
          className="project-menu"
          role="listbox"
          aria-label="Project for this message"
          onMouseDown={(event) => event.preventDefault()}
        >
          {projects.map((entry) => {
            const { full } = projectLabel(entry, projects, computerOf);
            return (
              <div
                key={entry.id}
                id={optionId(entry.id)}
                role="option"
                aria-selected={entry.id === project.id}
                className={entry.id === active.id ? "project-option active" : "project-option"}
                title={full}
                onMouseMove={() => setActiveId(entry.id)}
                onClick={() => choose(entry.id)}
              >
                {full}
              </div>
            );
          })}
        </div>
      )}
    </>
  );
}

interface MessageProjectProps extends PickerProps {
  announcement: Announcement;
}

export function MessageProject({ announcement, ...picker }: MessageProjectProps) {
  const { projects, label, waits } = picker;
  return (
    <>
      <span className="visually-hidden" id={MESSAGE_PROJECT_ID}>
        Goes to project {waits ? `${label.full}, ${WAITS}` : label.full}
      </span>
      <span className="visually-hidden" role="status">
        <span key={announcement.count}>{announcement.text}</span>
      </span>
      {projects.length > 1 ? (
        <ProjectPicker {...picker} />
      ) : (
        <span className="message-project" title={label.full}>
          <ChosenName label={label} waits={waits} />
        </span>
      )}
    </>
  );
}
