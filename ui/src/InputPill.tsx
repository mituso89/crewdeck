import { forwardRef } from "react";

import { KeyHint, useShortcuts } from "./Shortcuts";

interface InputPillProps {
  value: string;
  disabled: boolean;
  onChange: (value: string) => void;
  onSubmit: () => void;
  onTyping: (typing: boolean) => void;
}

export const InputPill = forwardRef<HTMLInputElement, InputPillProps>(function InputPill(
  { value, disabled, onChange, onSubmit, onTyping },
  ref,
) {
  const { clicked } = useShortcuts();
  return (
    <form
      className="input"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit();
      }}
    >
      <svg
        className="paperclip"
        width="16"
        height="16"
        viewBox="0 0 16 16"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        aria-hidden="true"
      >
        <path d="M13 8.2 7.8 13.4a3.54 3.54 0 0 1-5-5l5.6-5.6a2.36 2.36 0 0 1 3.34 3.34L6.2 11.7a1.18 1.18 0 0 1-1.67-1.67l4.9-4.9" />
      </svg>
      <input
        ref={ref}
        value={value}
        disabled={disabled}
        placeholder={disabled ? "Add a project to start" : "Give your assistant a task"}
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
      {!disabled && value.length === 0 && <KeyHint id="input.focus" />}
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
      </button>
    </form>
  );
});
