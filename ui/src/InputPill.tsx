import {
  type ClipboardEvent,
  type KeyboardEvent,
  forwardRef,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

import type { Project } from "@contract";

import { type DraftAttachment, isLongPaste, textOf } from "./attachments";
import { AttachmentTray } from "./AttachmentTray";
import { dragsFiles } from "./fileDrag";
import { MESSAGE_PROJECT_ID, MessageProject } from "./MessageProject";
import type { ProjectLabel } from "./projectLabel";
import { KeyHint, KeyTip, useShortcuts } from "./Shortcuts";
import type { AttachmentDraft } from "./useAttachments";
import type { Announcement } from "./useMessageProject";

const LINE_PX = 22;
const MAX_LINES = 6;
const COMPOSING_KEY_CODE = 229;

function isComposing(event: KeyboardEvent): boolean {
  return event.nativeEvent.isComposing || event.keyCode === COMPOSING_KEY_CODE;
}

interface InputPillProps {
  value: string;
  attachments: AttachmentDraft;
  projects: Project[];
  project: Project | null;
  projectLabel: ProjectLabel | null;
  announcement: Announcement;
  onChange: (value: string) => void;
  onAttach: () => void;
  onSubmit: () => void;
  onTyping: (typing: boolean) => void;
  onGrow: (px: number) => void;
  onAddProject: () => void;
  onChooseProject: (projectId: string) => void;
}

export const InputPill = forwardRef<HTMLTextAreaElement, InputPillProps>(function InputPill(
  {
    value,
    attachments,
    projects,
    project,
    projectLabel,
    announcement,
    onChange,
    onAttach,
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
  const tray = useRef<HTMLDivElement>(null);
  const [dropping, setDropping] = useState(false);
  const { items, problems, notice } = attachments;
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
      onGrow(height - LINE_PX + (tray.current?.offsetHeight ?? 0));
    };
    fit();
    window.addEventListener("resize", fit);
    return () => window.removeEventListener("resize", fit);
  }, [value, projectLabel?.full, projects.length, items, problems, notice, onGrow]);

  const paste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    const data = event.clipboardData;
    const text = data.getData("text/plain");
    const files = [...data.files];
    if (text ? !isLongPaste(text) : files.length === 0 && data.types.length > 0) {
      return;
    }
    event.preventDefault();
    onAttach();
    if (text) {
      attachments.addText(text);
    } else if (files.length > 0) {
      attachments.addFiles(files);
    } else {
      attachments.addFromClipboard();
    }
  };

  const putBack = (item: DraftAttachment) => {
    const element = field.current;
    const start = element?.selectionStart ?? value.length;
    const end = element?.selectionEnd ?? value.length;
    onChange(value.slice(0, start) + (textOf(item.bytes) ?? "") + value.slice(end));
    attachments.remove(item.key);
    element?.focus();
  };

  if (!project || !projectLabel) {
    return (
      <button type="button" className="btn primary add-project" onClick={onAddProject}>
        Add a project to start
      </button>
    );
  }
  return (
    <form
      className={dropping ? "input dropping" : "input"}
      onDragOver={(event) => {
        if (dragsFiles(event)) {
          event.preventDefault();
          event.dataTransfer.dropEffect = "copy";
          setDropping(true);
        }
      }}
      onDragLeave={(event) => {
        if (!(event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget))) {
          setDropping(false);
        }
      }}
      onDrop={(event) => {
        setDropping(false);
        if (dragsFiles(event)) {
          event.preventDefault();
          onAttach();
          attachments.addFiles([...event.dataTransfer.files]);
          field.current?.focus();
        }
      }}
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit();
      }}
    >
      <div ref={tray} className="attachment-row">
        <AttachmentTray
          items={items}
          problems={problems}
          notice={notice}
          onRemove={(key) => {
            attachments.remove(key);
            field.current?.focus();
          }}
          onPutBack={putBack}
        />
      </div>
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
        onPaste={paste}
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
      <button className={value.trim() || items.length > 0 ? "send ready" : "send"} type="submit" aria-label="Send">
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
      <span className="visually-hidden" role="status">
        {attachments.spoken}
      </span>
    </form>
  );
});
