import { rememberedPower } from "./rememberedCommands";

interface RememberChoiceProps {
  command: string;
  onRemember: () => void;
}

export function RememberChoice({ command, onRemember }: RememberChoiceProps) {
  return (
    <div className="remember-choice">
      <div className="remember-text">
        <code className="command-pill">{command}</code>
        <span>{rememberedPower}</span>
      </div>
      <button type="button" className="btn ghost small" onClick={onRemember}>
        Allow and remember for this project
      </button>
    </div>
  );
}
