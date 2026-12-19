import { useEffect, useMemo, useRef } from "react";

import type { Card } from "@contract";
import plexSans400 from "@fontsource/ibm-plex-sans/files/ibm-plex-sans-latin-400-normal.woff2?inline";

import { buildCardDocument, hasHtmlMarkup } from "./carddoc";
import { decisionOptions } from "./options";

export type EnterMotion = "rise" | "delayed" | "slide-next" | "slide-prev" | null;

interface CardDeckProps {
  card: Card;
  taskKeyLabel: string;
  position: number;
  total: number;
  newCount: number;
  stackDepth: number;
  maximized: boolean;
  leaving: boolean;
  enterMotion: EnterMotion;
  note: string;
  onNoteChange: (note: string) => void;
  onAnswer: (card: Card, optionId: string | null) => void;
  onPage: (direction: 1 | -1) => void;
  onToggleMaximize: () => void;
  onPutAside: () => void;
}

export function CardDeck({
  card,
  taskKeyLabel,
  position,
  total,
  newCount,
  stackDepth,
  maximized,
  leaving,
  enterMotion,
  note,
  onNoteChange,
  onAnswer,
  onPage,
  onToggleMaximize,
  onPutAside,
}: CardDeckProps) {
  const isDecision = card.shape.kind === "decision";
  const options = card.shape.kind === "decision" ? decisionOptions(card.shape.options) : [];
  const htmlBody = hasHtmlMarkup(card.bodyHtml);
  const doc = useMemo(() => buildCardDocument(card.bodyHtml, plexSans400), [card.bodyHtml]);
  const articleRef = useRef<HTMLElement>(null);
  const frameRef = useRef<HTMLIFrameElement>(null);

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

  const kindLabel =
    card.purpose === "permission"
      ? "PERMISSION"
      : card.purpose === "pullRequestMerge" || card.purpose === "localMerge"
        ? "MERGE"
        : card.purpose === "note"
          ? "NOTE"
          : "DECISION";
  const kindClass = `kind ${card.purpose === "pullRequestMerge" || card.purpose === "localMerge" ? "merge" : card.purpose}`;

  const classes = ["card"];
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

  const pagerClasses = ["pager"];
  if (enterMotion === "delayed" && !leaving) {
    pagerClasses.push("delayed");
  }
  if (maximized) {
    pagerClasses.push("hidden");
  }

  return (
    <>
      <div className="stack">
        {stackDepth > 1 && <div className="stack-layer l1" aria-hidden="true" />}
        {stackDepth > 2 && <div className="stack-layer l2" aria-hidden="true" />}
        <article ref={articleRef} className={classes.join(" ")} aria-label={card.title} tabIndex={-1}>
          <div className="row">
            <span className={kindClass}>
              {"\u25CF"} {kindLabel}
            </span>
            <span className="key">{taskKeyLabel}</span>
            <span style={{ flex: 1 }} />
            <div className="card-tools">
              <button
                type="button"
                className="tool-btn"
                onClick={onToggleMaximize}
                aria-label={maximized ? "Restore card size" : "Maximize card"}
              >
                <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M7 1h4v4M11 1 6.5 5.5M5 11H1V7M1 11l4.5-4.5" />
                </svg>
              </button>
              <button type="button" className="tool-btn" onClick={onPutAside} aria-label="Put card aside">
                <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M6 2v5M3.5 5 6 7.5 8.5 5M2 10h8" />
                </svg>
              </button>
            </div>
          </div>
          <h3>{card.title}</h3>
          {htmlBody ? (
            <iframe
              ref={frameRef}
              className="card-frame"
              title={card.title}
              sandbox=""
              referrerPolicy="no-referrer"
              srcDoc={doc}
            />
          ) : (
            <div className="card-text">{card.bodyHtml}</div>
          )}
          {card.purpose === "decision" && (
            <div className="reply">
              <input
                value={note}
                onChange={(event) => onNoteChange(event.target.value)}
                placeholder="anything to add?"
                aria-label="anything to add?"
              />
            </div>
          )}
          <div className="acts">
            {isDecision ? (
              options.map((option) => (
                <button
                  key={option.id}
                  type="button"
                  className={`btn ${option.style}`}
                  onClick={() => onAnswer(card, option.id)}
                >
                  {option.label} <span className="k">Ctrl+{option.key}</span>
                </button>
              ))
            ) : (
              <button type="button" className="btn primary" onClick={() => onAnswer(card, null)}>
                Got it <span className="k">Ctrl+1</span>
              </button>
            )}
          </div>
        </article>
      </div>
      <div className={pagerClasses.join(" ")} aria-hidden={maximized}>
        <button
          type="button"
          className="pager-btn"
          onClick={() => onPage(-1)}
          disabled={position <= 1}
          aria-label="Previous card"
        >
          &lsaquo;
        </button>
        <span>
          {position} / {total}
        </span>
        <button
          type="button"
          className="pager-btn"
          onClick={() => onPage(1)}
          disabled={position >= total}
          aria-label="Next card"
        >
          &rsaquo;
          {newCount > 0 && <span className="unseen-dot" aria-hidden="true" />}
        </button>
        {newCount > 0 && <span className="new">{newCount} NEW</span>}
      </div>
    </>
  );
}
