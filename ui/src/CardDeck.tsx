import { type KeyboardEvent, type RefObject, useEffect, useMemo, useRef, useState } from "react";

import type { Card, OtherComputer } from "@contract";
import plexSans400 from "@fontsource/ibm-plex-sans/files/ibm-plex-sans-latin-400-normal.woff2?inline";

import { cardAcceptsNote, cardCanBeShared } from "./cardKeys";
import { buildCardDocument } from "./carddoc";
import { MergeChange } from "./MergeChange";
import { ComputerTag, OutOfReach } from "./OnComputer";
import { decisionOptions } from "./options";
import { RememberChoice } from "./RememberChoice";
import { ShareDialog } from "./ShareDialog";
import { ariaKeys, KeyHint, KeyTip, useShortcuts } from "./Shortcuts";

export type EnterMotion = "rise" | "delayed" | "slide-next" | "slide-prev" | null;

interface CardDeckProps {
  card: Card;
  taskKeyLabel: string;
  stackDepth: number;
  maximized: boolean;
  leaving: boolean;
  enterMotion: EnterMotion;
  note: string;
  confirming: boolean;
  sharingOn: boolean;
  computer?: OtherComputer | null;
  now?: number;
  replyRef?: RefObject<HTMLInputElement | null>;
  onNoteChange: (note: string) => void;
  onAnswer: (card: Card, optionId: string | null) => void;
  onConfirm: (card: Card) => void;
  onKeep: () => void;
  onAllowAndRemember: (card: Card) => void;
  onToggleMaximize: () => void;
  onPutAside: () => void;
}

export function cardKindLabel(purpose: Card["purpose"]): string {
  switch (purpose) {
    case "permission":
      return "PERMISSION";
    case "merge":
      return "MERGE";
    case "note":
      return "NOTE";
    case "decision":
      return "DECISION";
  }
}

function ignoreHeldKey(event: KeyboardEvent) {
  if (event.repeat && (event.key === "Enter" || event.key === " ")) {
    event.preventDefault();
  }
}

function DiscardConfirm({
  onConfirm,
  onKeep,
  actsRef,
}: {
  onConfirm: () => void;
  onKeep: () => void;
  actsRef: RefObject<HTMLDivElement | null>;
}) {
  const keepRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const before = document.activeElement;
    const acts = actsRef.current;
    keepRef.current?.focus();
    return () => {
      const inside = before instanceof HTMLElement && before !== document.body && before.isConnected;
      const back = inside ? before : acts?.querySelector<HTMLElement>('[data-option="discard"]');
      back?.focus();
    };
  }, [actsRef]);
  return (
    <div
      className="confirm"
      role="alertdialog"
      aria-labelledby="discard-confirm-title"
      aria-describedby="discard-confirm-text"
      onKeyDown={ignoreHeldKey}
    >
      <p>
        <b id="discard-confirm-title">Discard this work?</b>{" "}
        <span id="discard-confirm-text">
          The task ends without merging. You can start it again from its record. Files git ignores are deleted for
          good.
        </span>
      </p>
      <div className="acts">
        <button
          type="button"
          className="btn danger"
          onClick={(event) => {
            if (event.detail < 2) {
              onConfirm();
            }
          }}
        >
          Discard work
        </button>
        <span style={{ flex: 1 }} />
        <button ref={keepRef} type="button" className="btn secondary" onClick={onKeep}>
          Go back
        </button>
      </div>
    </div>
  );
}

export function CardDeck({
  card,
  taskKeyLabel,
  stackDepth,
  maximized,
  leaving,
  enterMotion,
  note,
  confirming,
  sharingOn,
  computer = null,
  now = 0,
  replyRef,
  onNoteChange,
  onAnswer,
  onConfirm,
  onKeep,
  onAllowAndRemember,
  onToggleMaximize,
  onPutAside,
}: CardDeckProps) {
  const away = computer !== null && !computer.reachable;
  const isDecision = card.shape.kind === "decision";
  const options = card.shape.kind === "decision" ? decisionOptions(card.shape.options, card.purpose) : [];
  const doc = useMemo(() => buildCardDocument(card.bodyHtml, plexSans400), [card.bodyHtml]);
  const articleRef = useRef<HTMLElement>(null);
  const actsRef = useRef<HTMLDivElement>(null);
  const frameRef = useRef<HTMLIFrameElement>(null);
  const { clicked, hint } = useShortcuts();
  const [sharing, setSharing] = useState(false);

  useEffect(() => {
    const onBlur = () => {
      if (document.activeElement !== frameRef.current) {
        return;
      }
      window.setTimeout(() => articleRef.current?.focus(), 0);
    };
    window.addEventListener("blur", onBlur);
    return () => window.removeEventListener("blur", onBlur);
  }, []);

  const kindLabel = cardKindLabel(card.purpose);
  const kindClass = `kind ${card.purpose}`;

  const classes = ["card", card.purpose];
  if (maximized) {
    classes.push("maximized");
  }
  if (leaving) {
    classes.push("leave");
  } else if (enterMotion === "rise") {
    classes.push("enter");
  } else if (enterMotion === "delayed") {
    classes.push("enter", "delayed");
  } else if (enterMotion === "slide-next") {
    classes.push("enter", "slide-next");
  } else if (enterMotion === "slide-prev") {
    classes.push("enter", "slide-prev");
  }

  const frame = (
    <iframe
      ref={frameRef}
      className="card-frame"
      title={card.title}
      sandbox=""
      referrerPolicy="no-referrer"
      srcDoc={doc}
    />
  );

  return (
    <>
      {!maximized && stackDepth > 1 && <div className="stack-layer l1" aria-hidden="true" />}
      {!maximized && stackDepth > 2 && <div className="stack-layer l2" aria-hidden="true" />}
      <article ref={articleRef} className={classes.join(" ")} aria-label={card.title} tabIndex={-1}>
        <div className="row">
          <span className={kindClass}>
            {"\u25CF"} {kindLabel}
          </span>
          <span className="key">{taskKeyLabel}</span>
          <ComputerTag computer={computer} now={now} />
          <span style={{ flex: 1 }} />
          <div className="card-tools">
            {sharingOn && !away && cardCanBeShared(card) && (
              <button type="button" className="tool-btn" onClick={() => setSharing(true)} aria-label="Share card as a link">
                <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M6 7.5V1M3.5 3.5 6 1l2.5 2.5M2 6.5V11h8V6.5" />
                </svg>
                <KeyTip name="Share card as a link" />
              </button>
            )}
            <button
              type="button"
              className="tool-btn"
              onClick={(event) => {
                clicked("card.maximize", event);
                onToggleMaximize();
              }}
              aria-label={maximized ? "Restore card size" : "Maximize card"}
            >
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <path d="M7 1h4v4M11 1 6.5 5.5M5 11H1V7M1 11l4.5-4.5" />
              </svg>
              <KeyTip id="card.maximize" name={maximized ? "Restore card size" : "Maximize card"} />
            </button>
            <button
              type="button"
              className="tool-btn"
              onClick={(event) => {
                clicked("card.putAside", event);
                onPutAside();
              }}
              aria-label="Put card aside"
            >
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <path d="M6 2v5M3.5 5 6 7.5 8.5 5M2 10h8" />
              </svg>
              <KeyTip id="card.putAside" name="Put card aside" />
            </button>
          </div>
        </div>
        <h3 title={card.title}>{card.title}</h3>
        {card.purpose === "merge" ? (
          <MergeChange cardId={card.id} maximized={maximized} confirming={confirming} onOpen={onToggleMaximize}>
            {frame}
          </MergeChange>
        ) : (
          frame
        )}
        {cardAcceptsNote(card) && (
          <div className="reply">
            <input
              ref={replyRef}
              value={note}
              disabled={away}
              onChange={(event) => onNoteChange(event.target.value)}
              onMouseDown={(event) => {
                if (document.activeElement !== event.currentTarget) {
                  clicked("card.reply", event);
                }
              }}
              placeholder="anything to add?"
              aria-label="anything to add?"
            />
            {note.length === 0 && <KeyHint id="card.reply" />}
          </div>
        )}
        {computer && away && <OutOfReach computer={computer} now={now} />}
        {confirming && <DiscardConfirm onConfirm={() => onConfirm(card)} onKeep={onKeep} actsRef={actsRef} />}
        <div ref={actsRef} className="acts" hidden={confirming} onKeyDown={ignoreHeldKey}>
          {isDecision ? (
            options.map((option) => (
              <button
                key={option.id}
                type="button"
                className={`btn ${option.style}`}
                disabled={away}
                data-option={option.id}
                aria-keyshortcuts={ariaKeys(hint(`card.choose.${option.key}`))}
                onClick={(event) => {
                  clicked(`card.choose.${option.key}`, event);
                  onAnswer(card, option.id);
                }}
              >
                {option.label} <span className="choice mono">{option.key}</span>
                <KeyTip id={`card.choose.${option.key}`} />
              </button>
            ))
          ) : (
            <button
              type="button"
              className="btn primary"
              disabled={away}
              aria-keyshortcuts={ariaKeys(hint("card.choose.1"))}
              onClick={(event) => {
                clicked("card.choose.1", event);
                onAnswer(card, null);
              }}
            >
              Got it <span className="choice mono">1</span>
              <KeyTip id="card.choose.1" />
            </button>
          )}
        </div>
        {isDecision && card.purpose === "permission" && card.rememberCommand && (
          <RememberChoice command={card.rememberCommand} disabled={away} onRemember={() => onAllowAndRemember(card)} />
        )}
      </article>
      {sharing && <ShareDialog card={card} onClose={() => setSharing(false)} />}
    </>
  );
}
