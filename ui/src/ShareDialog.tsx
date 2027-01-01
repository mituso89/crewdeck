import { type KeyboardEvent, useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

import type { Card, CardSharing, SharedCard, SharePreview } from "@contract";

import { useCore } from "./core";
import { errorText } from "./ipc";
import { VisibleText } from "./VisibleText";

export const unclearLink =
  "GitHub did not confirm this link, so crewdeck does not know its address. Remove it, then share the card again.";

export const creatingLinkNote = "Creating link...";

export function SharedLink({ shared }: { shared: SharedCard }) {
  const [copied, setCopied] = useState<"done" | "failed" | null>(null);
  const url = shared.url;
  if (!url) {
    return <span className="share-unclear">{unclearLink}</span>;
  }
  const copy = () => {
    navigator.clipboard
      .writeText(url)
      .then(() => setCopied("done"))
      .catch(() => setCopied("failed"));
  };
  return (
    <span className="share-link">
      <span className="mono share-url">{url}</span>
      <button type="button" className="btn ghost small" onClick={copy}>
        {copied === "done" ? "Copied" : "Copy link"}
      </button>
      {copied === "failed" && (
        <span role="status">Could not copy. Select the address and copy it yourself.</span>
      )}
    </span>
  );
}

function PreviewBody({ preview }: { preview: SharePreview }) {
  return (
    <>
      <p className="share-lead">
        This creates a secret gist in the GitHub account <b className="mono">{preview.account}</b>. Anyone with the
        link can read it, and so can GitHub. Check the text below: it is all that is sent, as{" "}
        <span className="mono">{preview.fileName}</span>, with the description &ldquo;{preview.description}&rdquo;.
      </p>
      <pre className="viewer-text share-text" tabIndex={0} aria-label="Text that will be sent">
        <VisibleText text={preview.text} keep={"\n\t"} />
      </pre>
      <p className="viewer-note">
        crewdeck replaces your home folder and well-known tokens with [removed]. It cannot recognize other secrets or
        names. Later changes and your answer are not sent.
      </p>
    </>
  );
}

function SharedBody({ shared }: { shared: SharedCard }) {
  return (
    <>
      <p className="share-lead">
        {shared.url ? "Anyone with this link can read a copy of the card. It is" : "This copy may be"} a secret gist in
        the GitHub account <b className="mono">{shared.account}</b>.
      </p>
      <SharedLink shared={shared} />
      <p className="viewer-note">
        Remove link deletes the copy on GitHub. It cannot undo what someone already read or copied.
      </p>
    </>
  );
}

export function ShareDialog({ card, onClose }: { card: Card; onClose: () => void }) {
  const { cardSharing, creatingLink, removeCardLink, shareCard } = useCore();
  const [sharing, setSharing] = useState<CardSharing | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [creating, setCreating] = useState(false);
  const dialog = useRef<HTMLDivElement>(null);
  const cardId = card.id;

  const load = useCallback(
    () =>
      cardSharing(cardId)
        .then(setSharing)
        .catch((cause: unknown) => {
          setSharing(null);
          setProblem((shown) => shown ?? errorText(cause));
        }),
    [cardId, cardSharing],
  );

  useEffect(() => {
    creatingLink()
      .then((id) => setCreating(id === cardId))
      .catch(() => setCreating(false));
    void load();
  }, [cardId, load, creatingLink]);

  useEffect(() => {
    const before = document.activeElement;
    dialog.current?.focus();
    return () => {
      if (before instanceof HTMLElement && before.isConnected) {
        before.focus();
      }
    };
  }, []);

  const act = (action: Promise<unknown>) => {
    dialog.current?.focus();
    setBusy(true);
    setProblem(null);
    action
      .catch((cause: unknown) => setProblem(errorText(cause)))
      .then(load)
      .finally(() => {
        setBusy(false);
        dialog.current?.focus();
      });
  };

  const loading = sharing === null && problem === null;
  return createPortal(
    <div
      className="viewer-backdrop"
      onMouseDown={(event) => {
        event.stopPropagation();
        if (event.target === event.currentTarget) {
          event.preventDefault();
          onClose();
        }
      }}
    >
      <div
        ref={dialog}
        className="viewer share-dialog"
        role="dialog"
        aria-modal="true"
        aria-label="Share this card"
        aria-busy={loading || busy}
        tabIndex={-1}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (event.key === "Escape") {
            event.preventDefault();
            onClose();
          } else if (event.key === "Tab") {
            keepFocusInside(event, dialog.current);
          }
        }}
      >
        <div className="viewer-head">
          <span className="viewer-name share-title">
            {sharing?.kind === "shared" ? "This card is shared" : "Share this card"}
          </span>
        </div>
        {loading && <p className="viewer-note">{creating ? creatingLinkNote : <>Preparing the preview&hellip;</>}</p>}
        {sharing?.kind === "preview" && <PreviewBody preview={sharing.preview} />}
        {sharing?.kind === "shared" && <SharedBody shared={sharing.shared} />}
        {problem && (
          <p className="settings-error" role="alert">
            {problem}
          </p>
        )}
        <div className="acts">
          {sharing?.kind === "shared" && (
            <button type="button" className="btn danger" disabled={busy} onClick={() => act(removeCardLink(cardId))}>
              {busy ? "Removing..." : "Remove link"}
            </button>
          )}
          <span style={{ flex: 1 }} />
          <button type="button" className="btn secondary" onClick={onClose}>
            {sharing?.kind === "preview" ? "Cancel" : "Close"}
          </button>
          {sharing?.kind === "preview" && (
            <button
              type="button"
              className="btn primary"
              disabled={busy}
              onClick={() => act(shareCard({ cardId, preview: sharing.preview }))}
            >
              {busy ? "Creating..." : "Create link"}
            </button>
          )}
        </div>
      </div>
    </div>,
    document.body,
  );
}

function keepFocusInside(event: KeyboardEvent, dialog: HTMLElement | null) {
  const stops = [...(dialog?.querySelectorAll<HTMLElement>("button:not(:disabled), [tabindex='0']") ?? [])];
  const first = stops[0];
  const last = stops[stops.length - 1];
  const at = document.activeElement;
  if (event.shiftKey && (at === first || at === dialog)) {
    event.preventDefault();
    last?.focus();
  } else if (!event.shiftKey && at === last) {
    event.preventDefault();
    first?.focus();
  }
}
