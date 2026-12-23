import { useEffect, useMemo, useState } from "react";

import { type DraftAttachment, isPicture, kindLabel, pictureUrl, sizeLabel, toBase64 } from "./attachments";
import { AttachmentViewer, draftContent, TextGlyph } from "./AttachmentViewer";

interface AttachmentTrayProps {
  items: DraftAttachment[];
  problems: string[];
  notice: string | null;
  onRemove: (key: string) => void;
  onPutBack: (item: DraftAttachment) => void;
}

interface AttachmentItemProps {
  item: DraftAttachment;
  onOpen: () => void;
  onRemove: () => void;
  onPutBack: () => void;
}

function Thumbnail({ item }: { item: DraftAttachment }) {
  const url = useMemo(() => pictureUrl(item.mediaType, toBase64(item.bytes)), [item]);
  return <img className="attachment-thumb" src={url} alt="" />;
}

function AttachmentItem({ item, onOpen, onRemove, onPutBack }: AttachmentItemProps) {
  const size = sizeLabel(item.bytes.length);
  return (
    <li className="attachment">
      <button
        type="button"
        className="attachment-open"
        aria-label={`Open ${item.name}, ${kindLabel(item.mediaType)}, ${size}`}
        title={item.name}
        onClick={onOpen}
      >
        {isPicture(item.mediaType) ? <Thumbnail item={item} /> : <TextGlyph />}
        <span className="attachment-name">{item.name}</span>
        <span className="attachment-size mono">{size}</span>
      </button>
      {item.pastedText && (
        <button type="button" className="attachment-act" aria-label={`Put ${item.name} back as text`} onClick={onPutBack}>
          Put back as text
        </button>
      )}
      <button type="button" className="attachment-act" aria-label={`Remove ${item.name}`} onClick={onRemove}>
        <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
          <path d="m2 2 8 8M10 2l-8 8" />
        </svg>
      </button>
    </li>
  );
}

export function AttachmentTray({ items, problems, notice, onRemove, onPutBack }: AttachmentTrayProps) {
  const [openKey, setOpenKey] = useState<string | null>(null);
  const open = items.find((item) => item.key === openKey) ?? null;
  const gone = openKey !== null && open === null;
  useEffect(() => {
    if (gone) {
      setOpenKey(null);
    }
  }, [gone]);
  const content = useMemo(() => (open ? draftContent(open.bytes) : null), [open]);
  if (items.length === 0 && problems.length === 0) {
    return null;
  }
  return (
    <div className="attachment-tray">
      {items.length > 0 && (
        <ul className="attachments" aria-label="Attachments">
          {items.map((item) => (
            <AttachmentItem
              key={item.key}
              item={item}
              onOpen={() => setOpenKey(item.key)}
              onRemove={() => onRemove(item.key)}
              onPutBack={() => onPutBack(item)}
            />
          ))}
        </ul>
      )}
      <div className="attachment-messages">
        <div role="alert">
          {problems.map((problem) => (
            <div className="attachment-problem" key={problem}>
              {problem}
            </div>
          ))}
        </div>
        {notice !== null && <div className="attachment-notice">{notice}</div>}
      </div>
      {open && (
        <AttachmentViewer
          attachment={{ name: open.name, mediaType: open.mediaType, sizeBytes: open.bytes.length }}
          content={content}
          onClose={() => setOpenKey(null)}
        />
      )}
    </div>
  );
}
