import { rememberedPower } from "./rememberedCommands";

interface RememberChoiceProps {
  command: string;
  disabled?: boolean;
  onRemember: () => void;
}

export function RememberChoice({ command, disabled, onRemember }: RememberChoiceProps) {
  return (
    <div className="remember-choice">
      <div className="remember-text">
        <code className="command-pill">{command}</code>
        <span>{rememberedPower}</span>
      </div>
      <button type="button" className="btn ghost small" disabled={disabled} onClick={onRemember}>
        Allow and remember for this project
      </button>
    </div>
  );
}
