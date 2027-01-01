import { useEffect, useMemo, useRef } from "react";

import type { Card, Conversation } from "@contract";

import { SentAttachments } from "./AttachmentViewer";
import { cardKindLabel } from "./CardDeck";
import { cardTaskKeys, landsTogether } from "./cardTasks";
import { AtItsComputer } from "./core";
import { InlineText } from "./InlineText";
import { OnComputer } from "./OnComputer";
import { KeyTip, useShortcuts } from "./Shortcuts";
import { rowTime, threadItems } from "./thread";

export type DeckView = "list" | "stack" | "conversation";

const VIEWS: Array<{ view: DeckView; command: string; label: string; icon: string }> = [
  { view: "list", command: "deck.list", label: "Card list", icon: "M4.5 3.5h8M4.5 7.5h8M4.5 11.5h8M1.5 3.5h.5M1.5 7.5h.5M1.5 11.5h.5" },
  { view: "stack", command: "deck.stack", label: "Card stack", icon: "M2.5 5.5h10v7h-10zM4 3.5h7M5.5 1.5h4" },
  { view: "conversation", command: "deck.conversation", label: "Conversation", icon: "M2 3a1.5 1.5 0 0 1 1.5-1.5h8A1.5 1.5 0 0 1 13 3v6a1.5 1.5 0 0 1-1.5 1.5H6l-3 2.5v-2.5h0A1.5 1.5 0 0 1 2 9z" },
];

interface DeckBarProps {
  view: DeckView;
  position: number;
  total: number;
  newCount: number;
  newAhead: boolean;
  newBehind: boolean;
  asideCount: number;
  delayed: boolean;
  hidden: boolean;
  onView: (view: DeckView) => void;
  onPage: (direction: 1 | -1) => void;
}

export function DeckBar({
  view,
  position,
  total,
  newCount,
  newAhead,
  newBehind,
  asideCount,
  delayed,
  hidden,
  onView,
  onPage,
}: DeckBarProps) {
  const { clicked } = useShortcuts();
  const classes = ["pager"];
  if (delayed) {
    classes.push("delayed");
  }
  if (hidden) {
    classes.push("hidden");
  }
  return (
    <div className={classes.join(" ")} aria-hidden={hidden}>
      <div className="view-switch" role="group" aria-label="Deck view">
        {VIEWS.map((item) => (
          <button
            key={item.view}
            type="button"
            className={item.view === view ? "view-btn on" : "view-btn"}
            aria-label={item.label}
            aria-pressed={item.view === view}
            onClick={(event) => {
              clicked(item.command, event);
              onView(item.view);
            }}
          >
            <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d={item.icon} />
            </svg>
            <KeyTip id={item.command} name={item.label} />
          </button>
        ))}
      </div>
      {view === "stack" && total > 0 ? (
        <>
          <button
            type="button"
            className="pager-btn"
            onClick={(event) => {
              clicked("card.previous", event);
              onPage(-1);
            }}
            disabled={position <= 1}
            aria-label="Previous card"
          >
            &lsaquo;
            <KeyTip id="card.previous" name="Previous card" />
            {newBehind && <span className="unseen-dot" aria-hidden="true" />}
          </button>
          <span>
            {position} / {total}
          </span>
          <button
            type="button"
            className="pager-btn"
            onClick={(event) => {
              clicked("card.next", event);
              onPage(1);
            }}
            disabled={position >= total}
            aria-label="Next card"
          >
            <KeyTip id="card.next" name="Next card" />
            &rsaquo;
            {newAhead && <span className="unseen-dot" aria-hidden="true" />}
          </button>
          {newCount > 0 && <span className="new">{newCount} NEW</span>}
        </>
      ) : (
        <span>{total === 1 ? "1 card waiting" : `${total} cards waiting`}</span>
      )}
      {asideCount > 0 && view !== "list" && (
        <button
          type="button"
          className="aside-link"
          onClick={(event) => {
            clicked("deck.list", event);
            onView("list");
          }}
        >
          {asideCount} put aside
          <KeyTip id="deck.list" />
        </button>
      )}
    </div>
  );
}

function KindChip({ card }: { card: Card }) {
  return (
    <span className={`kind ${card.purpose}`}>
      {"\u25CF"} {cardKindLabel(card.purpose)}
    </span>
  );
}

interface DeckListProps {
  waiting: Card[];
  aside: Card[];
  seen: ReadonlySet<string>;
  keyOfTaskId: (taskId: string) => string;
  taskTitleOf: (taskId: string) => string;
  now: number;
  onOpen: (cardId: string) => void;
}

export function DeckList({ waiting, aside, seen, keyOfTaskId, taskTitleOf, now, onOpen }: DeckListProps) {
  const row = (card: Card, setAside: boolean) => (
    <button
      key={card.id}
      type="button"
      className="deck-row"
      onClick={() => onOpen(card.id)}
      aria-label={setAside ? `Bring back ${card.title}` : `Open ${card.title}`}
    >
      <span className={!setAside && !seen.has(card.id) ? "row-new on" : "row-new"} aria-hidden="true" />
      <KindChip card={card} />
      <span className="key">{keyOfTaskId(card.taskId)}</span>
      <span className="deck-row-main">
        <span className="deck-row-title">
          {card.title}{" "}
          <span className="task">
            {landsTogether(card) ? cardTaskKeys(card, keyOfTaskId) : taskTitleOf(card.taskId)}
          </span>
        </span>
        <OnComputer id={card.taskId} now={now} />
      </span>
      <span className="when">{rowTime(card.createdAtMs, now)}</span>
    </button>
  );
  return (
    <section className="card deck-panel" aria-label="Cards waiting">
      <div className="panel-heading">Cards waiting &middot; {waiting.length}</div>
      <div className="panel-body">
        {waiting.length === 0 && <div className="panel-empty">Nothing is waiting on you.</div>}
        {waiting.map((card) => row(card, false))}
        {aside.length > 0 && (
          <>
            <div className="panel-heading sub">Put aside &middot; {aside.length}</div>
            {aside.map((card) => row(card, true))}
          </>
        )}
      </div>
    </section>
  );
}

interface ConversationViewProps {
  conversation: Conversation | null;
  openIds: ReadonlySet<string>;
  keyOfTaskId: (taskId: string) => string;
  now: number;
  onOpen: (cardId: string) => void;
}

export function ConversationView({ conversation, openIds, keyOfTaskId, now, onOpen }: ConversationViewProps) {
  const items = useMemo(() => (conversation ? threadItems(conversation, now) : []), [conversation, now]);
  const bodyRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const body = bodyRef.current;
    if (body) {
      body.scrollTop = body.scrollHeight;
    }
  }, [items.length]);
  return (
    <section className="card deck-panel" aria-label="Conversation">
      <div className="panel-heading">Conversation</div>
      <div className="panel-body thread" ref={bodyRef}>
        {conversation && items.length === 0 && <div className="panel-empty">Nothing said yet.</div>}
        {items.map((item) => {
          switch (item.type) {
            case "day":
              return (
                <div key={item.key} className="thread-day">
                  <span>{item.label}</span>
                </div>
              );
            case "time":
              return (
                <div key={item.key} className="thread-time">
                  {item.label}
                </div>
              );
            case "said":
              return (
                <div key={item.key} className="thread-said">
                  {item.text}
                  <AtItsComputer id={item.from}>
                    <SentAttachments attachments={item.attachments ?? []} />
                  </AtItsComputer>
                  <OnComputer id={item.from} now={now} />
                </div>
              );
            case "replied":
              return (
                <div key={item.key} className="thread-replied">
                  <svg className="exchange-glyph" width="11" height="11" viewBox="0 0 11 11" fill="none" stroke="currentColor" strokeWidth="1.2" aria-hidden="true">
                    <circle cx="5.5" cy="5.5" r="4.5" />
                    <circle cx="5.5" cy="5.5" r="1.4" fill="currentColor" stroke="none" />
                  </svg>
                  <span className="exchange-reply-text">
                    <InlineText text={item.text} />
                    <OnComputer id={item.from} now={now} />
                  </span>
                </div>
              );
            case "card": {
              const open = openIds.has(item.card.id);
              return (
                <button
                  key={item.key}
                  type="button"
                  className="thread-card"
                  disabled={!open}
                  onClick={() => onOpen(item.card.id)}
                  aria-label={open ? `Open ${item.card.title}` : item.card.title}
                >
                  <KindChip card={item.card} />
                  <span className="thread-card-title">{item.card.title}</span>
                  <span className="key">{cardTaskKeys(item.card, keyOfTaskId)}</span>
                  <OnComputer id={item.card.taskId} now={now} />
                </button>
              );
            }
            case "answered":
              return (
                <div key={item.key} className="thread-answered">
                  {item.text}
                  <OnComputer id={item.from} now={now} />
                </div>
              );
          }
        })}
      </div>
    </section>
  );
}
