import { forwardRef } from "react";

import { KeyHint, KeyTip, useShortcuts } from "./Shortcuts";

interface InputPillProps {
  value: string;
  noProject: boolean;
  onChange: (value: string) => void;
  onSubmit: () => void;
  onTyping: (typing: boolean) => void;
  onAddProject: () => void;
}

export const InputPill = forwardRef<HTMLInputElement, InputPillProps>(function InputPill(
  { value, noProject, onChange, onSubmit, onTyping, onAddProject },
  ref,
) {
  const { clicked } = useShortcuts();
  if (noProject) {
    return (
      <button type="button" className="input add-project" onClick={onAddProject}>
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
      <input
        ref={ref}
        value={value}
        placeholder="Give your assistant a task"
        aria-label="Give your assistant a task"
        onChange={(event) => {
          onChange(event.target.value);
          onTyping(event.target.value.length > 0);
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
