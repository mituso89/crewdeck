import { Fragment } from "react";

interface InlinePart {
  text: string;
  code: boolean;
}

function inlineCodeParts(text: string): InlinePart[] {
  const parts: InlinePart[] = [];
  let rest = text;
  while (rest.length > 0) {
    const open = rest.indexOf("`");
    if (open === -1) {
      parts.push({ text: rest, code: false });
      break;
    }
    const close = rest.indexOf("`", open + 1);
    if (close === -1) {
      parts.push({ text: rest, code: false });
      break;
    }
    if (open > 0) {
      parts.push({ text: rest.slice(0, open), code: false });
    }
    parts.push({ text: rest.slice(open + 1, close), code: true });
    rest = rest.slice(close + 1);
  }
  return parts;
}

export function InlineText({ text }: { text: string }) {
  return inlineCodeParts(text).map((part, index) =>
    part.code ? <code key={index}>{part.text}</code> : <Fragment key={index}>{part.text}</Fragment>,
  );
}
