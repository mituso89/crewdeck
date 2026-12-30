import { type FormEvent, useState } from "react";

import type { ServiceKey } from "@contract";

import { SettingsRow } from "./SettingsControls";
import {
  addServiceKeyCopy,
  keysInMemoryNote,
  serviceKeyMemoryNote,
  serviceKeySaved,
  serviceKeysIntro,
  serviceKeyTitle,
} from "./settingsState";
import { useBusyAction } from "./useBusyAction";
import type { ServiceKeyActions } from "./useServiceKeys";

export function SecretField({
  label,
  placeholder,
  value,
  autoFocus,
  onChange,
}: {
  label: string;
  placeholder: string;
  value: string;
  autoFocus?: boolean;
  onChange: (value: string) => void;
}) {
  return (
    <input
      type="password"
      className="settings-input service-key-value"
      value={value}
      placeholder={placeholder}
      autoComplete="new-password"
      spellCheck={false}
      aria-label={label}
      autoFocus={autoFocus}
      onChange={(event) => onChange(event.target.value)}
    />
  );
}

function ReplaceKeyForm({
  title,
  replace,
  onDone,
}: {
  title: string;
  replace: (value: string) => Promise<void>;
  onDone: () => void;
}) {
  const [value, setValue] = useState("");
  const { busy, error, run } = useBusyAction();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    run(() => replace(value), onDone);
  };
  return (
    <form className="service-key-form" aria-label={`Replace ${title}`} onSubmit={submit}>
      <div className="service-key-fields">
        <SecretField label={`New key for ${title}`} placeholder="Paste the key" value={value} autoFocus onChange={setValue} />
        <button type="button" className="btn ghost" disabled={busy} onClick={onDone}>
          Cancel
        </button>
        <button type="submit" className="btn primary" disabled={busy || !value.trim()}>
          {busy ? "Saving..." : "Save"}
        </button>
      </div>
      {error && <div className="settings-error">{error}</div>}
    </form>
  );
}

export function ServiceKeyRow({ serviceKey, actions }: { serviceKey: ServiceKey; actions: ServiceKeyActions }) {
  const [mode, setMode] = useState<"show" | "replace" | "delete">("show");
  const { busy, error, setError, run } = useBusyAction();
  const title = serviceKeyTitle(serviceKey);
  const show = () => {
    setError(null);
    setMode("show");
  };
  return (
    <SettingsRow
      title={<span className="service-key-title">{title}</span>}
      sentence={serviceKeySaved(serviceKey)}
      error={error}
      control={
        mode === "replace" ? undefined : mode === "delete" ? (
          <>
            <button type="button" className="btn ghost" disabled={busy} onClick={show}>
              Keep
            </button>
            <button
              type="button"
              className="btn danger"
              disabled={busy}
              onClick={() => run(() => actions.remove(serviceKey.id), show)}
            >
              {busy ? "Deleting..." : "Delete"}
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="btn ghost"
              aria-label={`Replace ${title}`}
              onClick={() => setMode("replace")}
            >
              Replace
            </button>
            <button type="button" className="btn ghost" aria-label={`Delete ${title}`} onClick={() => setMode("delete")}>
              Delete
            </button>
          </>
        )
      }
    >
      {serviceKey.onlyInMemory && (
        <div className="service-key-note">{serviceKeyMemoryNote(serviceKey.onlyInMemory)}</div>
      )}
      {mode === "replace" && (
        <ReplaceKeyForm title={title} replace={(value) => actions.replace(serviceKey.id, value)} onDone={show} />
      )}
    </SettingsRow>
  );
}

export function AddServiceKeyRow({ actions }: { actions: ServiceKeyActions }) {
  const [service, setService] = useState("");
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const { busy, error, run } = useBusyAction();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    run(
      () => actions.add(service, name, value),
      () => {
        setService("");
        setName("");
        setValue("");
      },
    );
  };
  return (
    <SettingsRow title={addServiceKeyCopy.title} sentence={addServiceKeyCopy.sentence}>
      <form className="service-key-form" aria-label="New service key" onSubmit={submit}>
        <div className="service-key-fields">
          <input
            className="settings-input"
            value={service}
            placeholder="Service, such as Azure DevOps"
            aria-label="New key service"
            onChange={(event) => setService(event.target.value)}
          />
          <input
            className="settings-input"
            value={name}
            placeholder="Name, such as Work"
            aria-label="New key name"
            onChange={(event) => setName(event.target.value)}
          />
          <SecretField label="New key value" placeholder="Paste the key" value={value} onChange={setValue} />
          <button
            type="submit"
            className="btn primary"
            disabled={busy || !service.trim() || !name.trim() || !value.trim()}
          >
            {busy ? "Saving..." : "Save"}
          </button>
        </div>
        {error && <div className="settings-error">{error}</div>}
      </form>
    </SettingsRow>
  );
}

export function KeysInMemoryNote() {
  return <p className="service-key-note keys-in-memory">{keysInMemoryNote}</p>;
}

export function ServiceKeysSection({ actions, keysInMemory }: { actions: ServiceKeyActions; keysInMemory: boolean }) {
  const { list, error } = actions;
  return (
    <>
      <p className="settings-intro">{serviceKeysIntro}</p>
      {keysInMemory && <KeysInMemoryNote />}
      {error && <div className="settings-error">{error}</div>}
      {list?.length === 0 && <div className="settings-row quiet-row">No keys saved yet</div>}
      {list?.map((serviceKey) => (
        <ServiceKeyRow key={serviceKey.id} serviceKey={serviceKey} actions={actions} />
      ))}
      <AddServiceKeyRow actions={actions} />
    </>
  );
}
