import { InlineText } from "./InlineText";

interface ExchangeLineProps {
  text: string;
  reply: string | null;
}

export function ExchangeLine({ text, reply }: ExchangeLineProps) {
  return (
    <div className="exchange">
      <div className="exchange-bubble">{text}</div>
      {reply !== null && (
        <div className="exchange-reply">
          <svg
            className="exchange-glyph"
            width="11"
            height="11"
            viewBox="0 0 11 11"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.2"
            aria-hidden="true"
          >
            <circle cx="5.5" cy="5.5" r="4.5" />
            <circle cx="5.5" cy="5.5" r="1.4" fill="currentColor" stroke="none" />
          </svg>
          <span className="exchange-reply-text">
            <InlineText text={reply} />
          </span>
        </div>
      )}
    </div>
  );
}
