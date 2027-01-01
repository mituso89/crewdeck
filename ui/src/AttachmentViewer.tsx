import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

import type { Attachment } from "@contract";

import { fromBase64, isPicture, kindLabel, pictureUrl, sizeLabel, textOf, toBase64 } from "./attachments";
import { useCore } from "./core";
import { errorText } from "./ipc";

export type ViewedContent = { base64: string } | { problem: string } | null;

interface AttachmentViewerProps {
  attachment: Pick<Attachment, "name" | "mediaType" | "sizeBytes">;
  content: ViewedContent;
  onClose: () => void;
}

const REMOVED =
  "This content is no longer stored. crewdeck removes it 30 days after it was sent, once every task that uses it is finished.";

function ViewedBody({ attachment, content }: Omit<AttachmentViewerProps, "onClose">) {
  const [broken, setBroken] = useState(false);
  if (content === null) {
    return <p className="viewer-note">Opening&hellip;</p>;
  }
  if ("problem" in content) {
    return <p className="viewer-note">{content.problem}</p>;
  }
  if (!isPicture(attachment.mediaType)) {
    return (
      <pre className="viewer-text" tabIndex={0} aria-label={`Text of ${attachment.name}`}>
        {textOf(fromBase64(content.base64))}
      </pre>
    );
  }
  return broken ? (
    <p className="viewer-note">This picture is damaged and cannot be shown.</p>
  ) : (
    <img
      className="viewer-picture"
      src={pictureUrl(attachment.mediaType, content.base64)}
      alt={attachment.name}
      onError={() => setBroken(true)}
    />
  );
}

export function AttachmentViewer({ attachment, content, onClose }: AttachmentViewerProps) {
  const dialog = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const before = document.activeElement;
    close.current?.focus();
    return () => {
      if (before instanceof HTMLElement && before.isConnected) {
        before.focus();
      }
    };
  }, []);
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
        className="viewer"
        role="dialog"
        aria-modal="true"
        tabIndex={-1}
        aria-label={attachment.name}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (event.key === "Escape") {
            event.preventDefault();
            onClose();
          } else if (event.key === "Tab") {
            event.preventDefault();
            const text = dialog.current?.querySelector<HTMLElement>(".viewer-text");
            (document.activeElement === close.current && text ? text : close.current)?.focus();
          }
        }}
      >
        <div className="viewer-head">
          <span className="viewer-name">{attachment.name}</span>
          <span className="viewer-size mono">
            {kindLabel(attachment.mediaType)} &middot; {sizeLabel(attachment.sizeBytes)}
          </span>
          <button ref={close} type="button" className="tool-btn" aria-label={`Close ${attachment.name}`} onClick={onClose}>
            <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
              <path d="m2 2 8 8M10 2l-8 8" />
            </svg>
          </button>
        </div>
        <ViewedBody attachment={attachment} content={content} />
      </div>
    </div>,
    document.body,
  );
}

export function TextGlyph() {
  return (
    <svg className="attachment-glyph" width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M3 1.5h5.5L11 4v8.5H3zM5 6h4M5 8.2h4M5 10.4h2.5" />
    </svg>
  );
}

function PictureGlyph() {
  return (
    <svg className="attachment-glyph" width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M1.5 2.5h11v9h-11zM1.5 9.5l3-3 3 3 2-2 3 3" />
      <circle cx="9.3" cy="5" r=".9" />
    </svg>
  );
}

export function SentAttachments({ attachments }: { attachments: Attachment[] }) {
  const { attachmentContent } = useCore();
  const [open, setOpen] = useState<{ attachment: Attachment; content: ViewedContent } | null>(null);
  const show = (attachment: Attachment) => {
    setOpen({ attachment, content: null });
    attachmentContent(attachment.id)
      .then(({ base64 }): ViewedContent => (base64 == null ? { problem: REMOVED } : { base64 }))
      .catch((cause: unknown): ViewedContent => ({ problem: errorText(cause) }))
      .then((content) =>
        setOpen((shown) => (shown?.attachment.id === attachment.id ? { attachment, content } : shown)),
      );
  };
  if (attachments.length === 0) {
    return null;
  }
  return (
    <span className="sent-attachments">
      {attachments.map((attachment) => (
        <button
          key={attachment.id}
          type="button"
          className="attachment-open sent"
          aria-label={`Open ${attachment.name}, ${kindLabel(attachment.mediaType)}, ${sizeLabel(attachment.sizeBytes)}`}
          onClick={() => show(attachment)}
        >
          {isPicture(attachment.mediaType) ? <PictureGlyph /> : <TextGlyph />}
          <span className="attachment-name">{attachment.name}</span>
          <span className="attachment-size mono">{sizeLabel(attachment.sizeBytes)}</span>
        </button>
      ))}
      {open && <AttachmentViewer attachment={open.attachment} content={open.content} onClose={() => setOpen(null)} />}
    </span>
  );
}

export function draftContent(bytes: Uint8Array): ViewedContent {
  return { base64: toBase64(bytes) };
}
