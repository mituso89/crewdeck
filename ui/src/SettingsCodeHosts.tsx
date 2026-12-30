import { type FormEvent, useState } from "react";

import type { CodeHostKind, CodeHostView } from "@contract";

import { codeHostKindList, codeHostKinds, codeHostNote, codeHostSentence, codeHostsIntro } from "./codeHosts";
import { SettingsRow } from "./SettingsControls";
import { KeysInMemoryNote, SecretField } from "./SettingsServiceKeys";
import { useBusyAction } from "./useBusyAction";
import type { CodeHostActions } from "./useCodeHosts";

function ReplaceTokenForm({
  address,
  save,
  onDone,
}: {
  address: string;
  save: (token: string) => Promise<void>;
  onDone: () => void;
}) {
  const [token, setToken] = useState("");
  const { busy, error, run } = useBusyAction();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    run(() => save(token), onDone);
  };
  return (
    <form className="service-key-form" aria-label={`Replace the token for ${address}`} onSubmit={submit}>
      <div className="service-key-fields">
        <SecretField
          label={`New token for ${address}`}
          placeholder="Paste the access token"
          value={token}
          autoFocus
          onChange={setToken}
        />
        <button type="button" className="btn ghost" disabled={busy} onClick={onDone}>
          Cancel
        </button>
        <button type="submit" className="btn primary" disabled={busy || !token.trim()}>
          {busy ? "Checking..." : "Save"}
        </button>
      </div>
      {error && <div className="settings-error">{error}</div>}
    </form>
  );
}

export function CodeHostRow({ host, actions }: { host: CodeHostView; actions: CodeHostActions }) {
  const [mode, setMode] = useState<"show" | "replace" | "remove">("show");
  const { busy, error, setError, run } = useBusyAction();
  const note = codeHostNote(host);
  const show = () => {
    setError(null);
    setMode("show");
  };
  return (
    <SettingsRow
      title={<span className="service-key-title">{host.address}</span>}
      sentence={
        mode === "remove"
          ? `This also deletes its access token from this computer. Open ${codeHostKinds[host.kind].requests} stay on the server, but crewdeck can no longer read or merge them.`
          : codeHostSentence(host)
      }
      error={error}
      control={
        mode === "replace" ? undefined : mode === "remove" ? (
          <>
            <button type="button" className="btn ghost" disabled={busy} onClick={show}>
              Keep
            </button>
            <button
              type="button"
              className="btn danger"
              disabled={busy}
              onClick={() => run(() => actions.remove(host.id), show)}
            >
              {busy ? "Removing..." : "Remove"}
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="btn ghost"
              aria-label={`Replace the token for ${host.address}`}
              onClick={() => setMode("replace")}
            >
              Replace token
            </button>
            <button
              type="button"
              className="btn ghost"
              aria-label={`Remove ${host.address}`}
              onClick={() => setMode("remove")}
            >
              Remove
            </button>
          </>
        )
      }
    >
      {note && mode === "show" && <div className="service-key-note">{note}</div>}
      {mode === "replace" && (
        <ReplaceTokenForm address={host.address} save={(token) => actions.save(host.kind, host.address, token)} onDone={show} />
      )}
    </SettingsRow>
  );
}

export function AddCodeHostRow({ kind, actions }: { kind: CodeHostKind; actions: CodeHostActions }) {
  const { add, server, startAddress } = codeHostKinds[kind];
  const [address, setAddress] = useState(startAddress);
  const [token, setToken] = useState("");
  const { busy, error, run } = useBusyAction();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    run(
      () => actions.save(kind, address, token),
      () => {
        setAddress("");
        setToken("");
      },
    );
  };
  return (
    <SettingsRow title={add.title} sentence={add.sentence}>
      <form className="service-key-form" aria-label={`New ${server}`} onSubmit={submit}>
        <div className="service-key-fields">
          <input
            className="settings-input"
            value={address}
            placeholder={`Address, such as ${startAddress}`}
            aria-label={`Address of the ${server}`}
            autoComplete="off"
            spellCheck={false}
            onChange={(event) => setAddress(event.target.value)}
          />
          <SecretField label="Access token" placeholder="Paste the access token" value={token} onChange={setToken} />
          <button type="submit" className="btn primary" disabled={busy || !address.trim() || !token.trim()}>
            {busy ? "Checking..." : "Save"}
          </button>
        </div>
        {error && <div className="settings-error">{error}</div>}
      </form>
    </SettingsRow>
  );
}

export function CodeHostsSection({ actions, keysInMemory }: { actions: CodeHostActions; keysInMemory: boolean }) {
  const { list, error } = actions;
  return (
    <>
      <p className="settings-intro">{codeHostsIntro}</p>
      {keysInMemory && <KeysInMemoryNote />}
      {error && <div className="settings-error">{error}</div>}
      {list?.length === 0 && <div className="settings-row quiet-row">No servers added yet</div>}
      {list?.map((host) => (
        <CodeHostRow key={host.id} host={host} actions={actions} />
      ))}
      {codeHostKindList.map((kind) => (
        <AddCodeHostRow key={kind} kind={kind} actions={actions} />
      ))}
    </>
  );
}
