import { type KeyboardEvent, forwardRef, useImperativeHandle, useLayoutEffect, useRef } from "react";

import type { Project } from "@contract";

import { MESSAGE_PROJECT_ID, MessageProject } from "./MessageProject";
import type { Announcement } from "./useMessageProject";
import type { ProjectLabel } from "./projectLabel";
import { KeyHint, KeyTip, useShortcuts } from "./Shortcuts";

const LINE_PX = 22;
const MAX_LINES = 6;
const COMPOSING_KEY_CODE = 229;

function isComposing(event: KeyboardEvent): boolean {
  return event.nativeEvent.isComposing || event.keyCode === COMPOSING_KEY_CODE;
}

interface InputPillProps {
  value: string;
  projects: Project[];
  project: Project | null;
  projectLabel: ProjectLabel | null;
  announcement: Announcement;
  onChange: (value: string) => void;
  onSubmit: () => void;
  onTyping: (typing: boolean) => void;
  onGrow: (px: number) => void;
  onAddProject: () => void;
  onChooseProject: (projectId: string) => void;
}

export const InputPill = forwardRef<HTMLTextAreaElement, InputPillProps>(function InputPill(
  {
    value,
    projects,
    project,
    projectLabel,
    announcement,
    onChange,
    onSubmit,
    onTyping,
    onGrow,
    onAddProject,
    onChooseProject,
  },
  ref,
) {
  const { clicked } = useShortcuts();
  const field = useRef<HTMLTextAreaElement>(null);
  useImperativeHandle(ref, () => field.current as HTMLTextAreaElement);

  useLayoutEffect(() => {
    const fit = () => {
      const element = field.current;
      if (!element) {
        onGrow(0);
        return;
      }
      element.style.height = "auto";
      const height = Math.max(LINE_PX, Math.min(element.scrollHeight, LINE_PX * MAX_LINES));
      element.style.height = `${height}px`;
      onGrow(height - LINE_PX);
    };
    fit();
    window.addEventListener("resize", fit);
    return () => window.removeEventListener("resize", fit);
  }, [value, projectLabel?.full, projects.length, onGrow]);

  if (!project || !projectLabel) {
    return (
      <button type="button" className="btn primary add-project" onClick={onAddProject}>
        Add a project to start
      </button>
    );
  }
  return (
    <form
      className="input"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit();
      }}
    >
      <textarea
        ref={field}
        rows={1}
        value={value}
        placeholder="Give your assistant a task"
        aria-label="Give your assistant a task"
        aria-describedby={MESSAGE_PROJECT_ID}
        onChange={(event) => {
          onChange(event.target.value);
          onTyping(event.target.value.length > 0);
        }}
        onKeyDown={(event) => {
          const modified = event.shiftKey || event.ctrlKey || event.altKey || event.metaKey;
          if (event.key === "Enter" && !modified && !isComposing(event)) {
            event.preventDefault();
            onSubmit();
          }
        }}
        onFocus={(event) => onTyping(event.target.value.length > 0)}
        onBlur={() => onTyping(false)}
        onMouseDown={(event) => {
          if (document.activeElement !== event.currentTarget) {
            clicked("input.focus", event);
          }
        }}
      />
      {value.length === 0 && <KeyHint id="input.focus" />}
      <MessageProject
        projects={projects}
        project={project}
        label={projectLabel}
        announcement={announcement}
        field={field}
        onChoose={onChooseProject}
      />
      <button className={value.trim() ? "send ready" : "send"} type="submit" aria-label="Send">
        <svg
          width="14"
          height="14"
          viewBox="0 0 14 14"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M7 12V2M2.5 6.5 7 2l4.5 4.5" />
        </svg>
        <KeyTip name="Send" />
      </button>
    </form>
  );
});
