import { type KeyboardEvent, useEffect, useMemo, useRef, useState } from "react";

import { type Command, commandGroupLabel } from "./commands";
import { resultOrder, searchCommands } from "./commandMatch";

interface CommandSearchProps {
  commands: Command[];
  onClose: () => void;
  onRun: (command: Command) => void;
}

function optionId(command: Command): string {
  return `command-${command.id}`;
}

export function CommandSearch({ commands, onClose, onRun }: CommandSearchProps) {
  const [query, setQuery] = useState("");
  const [activeId, setActiveId] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const groups = useMemo(() => searchCommands(commands, query), [commands, query]);
  const enabled = useMemo(
    () => resultOrder(groups).filter((command) => command.disabledReason === null),
    [groups],
  );
  const active = enabled.find((command) => command.id === activeId) ?? enabled[0] ?? null;

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  useEffect(() => {
    if (!active) {
      return;
    }
    const row = listRef.current?.querySelector(`[id="${optionId(active)}"]`);
    row?.scrollIntoView?.({ block: "nearest" });
  }, [active]);

  const move = (step: 1 | -1) => {
    if (enabled.length === 0) {
      return;
    }
    const at = active ? enabled.indexOf(active) : -1;
    const next = enabled[(at + step + enabled.length) % enabled.length];
    setActiveId(next.id);
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onClose();
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      move(1);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      move(-1);
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (active) {
        onRun(active);
      }
    } else if (event.key === "Tab") {
      event.preventDefault();
    }
  };

  return (
    <div
      className="search-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          event.preventDefault();
          onClose();
        }
      }}
    >
      <div
        className="search"
        role="dialog"
        aria-modal="true"
        aria-label="Command search"
        onKeyDown={onKeyDown}
        onMouseDown={(event) => {
          if (event.target !== inputRef.current) {
            event.preventDefault();
          }
        }}
      >
        <input
          ref={inputRef}
          className="search-input"
          value={query}
          placeholder="Search commands and tasks"
          role="combobox"
          aria-label="Search commands and tasks"
          aria-expanded="true"
          aria-controls="command-results"
          aria-autocomplete="list"
          aria-activedescendant={active ? optionId(active) : undefined}
          spellCheck={false}
          autoComplete="off"
          onChange={(event) => {
            setQuery(event.target.value);
            setActiveId(null);
          }}
        />
        <div className="search-results" id="command-results" role="listbox" aria-label="Commands" ref={listRef}>
          {groups.length === 0 && <div className="search-empty">Nothing matches</div>}
          {groups.map((entry) => (
            <div key={entry.group} role="group" aria-labelledby={`command-group-${entry.group}`}>
              <div className="search-label" id={`command-group-${entry.group}`}>
                {commandGroupLabel(entry.group)}
              </div>
              {entry.commands.map((command) => {
                const disabled = command.disabledReason !== null;
                const selected = active?.id === command.id;
                return (
                  <div
                    key={command.id}
                    id={optionId(command)}
                    role="option"
                    aria-selected={selected}
                    aria-disabled={disabled || undefined}
                    className={selected ? "search-row active" : "search-row"}
                    onMouseMove={() => {
                      if (!disabled && !selected) {
                        setActiveId(command.id);
                      }
                    }}
                    onClick={() => {
                      if (!disabled) {
                        onRun(command);
                      }
                    }}
                  >
                    <div className="search-text">
                      <div className="search-name">{command.name}</div>
                      <div className="search-sub">{command.disabledReason ?? command.description}</div>
                    </div>
                    {command.keys && <span className="search-keys mono">{command.keys}</span>}
                  </div>
                );
              })}
            </div>
          ))}
        </div>
        <div className="search-foot mono" aria-hidden="true">
          <span className="k">↑ ↓</span> move &middot; <span className="k">Enter</span> run &middot;{" "}
          <span className="k">Esc</span> close
        </div>
      </div>
    </div>
  );
}
