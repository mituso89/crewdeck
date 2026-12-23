import { InlineText } from "./InlineText";
import { ProjectName } from "./MessageProject";
import type { ProjectLabel } from "./projectLabel";

interface ExchangeLineProps {
  project: ProjectLabel | null;
  text: string;
  reply: string | null;
}

export function ExchangeLine({ project, text, reply }: ExchangeLineProps) {
  return (
    <div className="exchange">
      <div className="exchange-sent">
        {project && (
          <span className="exchange-project" title={project.full}>
            <span className="exchange-to">Sent to</span> <ProjectName label={project} />
          </span>
        )}
        <div className="exchange-bubble">{text}</div>
      </div>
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
