import { Fragment } from "react";

export interface VisiblePart {
  text: string;
  hidden: boolean;
}

const HIDDEN = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u;

function nameOf(character: string): string {
  const code = character.codePointAt(0) ?? 0;
  if (code < 0x20) {
    return String.fromCodePoint(0x2400 + code);
  }
  if (code === 0x7f) {
    return "\u2421";
  }
  return `U+${code.toString(16).toUpperCase().padStart(4, "0")}`;
}

export function visibleParts(text: string, keep = ""): VisiblePart[] {
  const parts: VisiblePart[] = [];
  let plain = "";
  for (const character of text) {
    if (!HIDDEN.test(character) || keep.includes(character)) {
      plain += character;
      continue;
    }
    if (plain) {
      parts.push({ text: plain, hidden: false });
      plain = "";
    }
    parts.push({ text: nameOf(character), hidden: true });
  }
  if (plain) {
    parts.push({ text: plain, hidden: false });
  }
  return parts;
}

export function visibleString(text: string): string {
  return visibleParts(text)
    .map((part) => part.text)
    .join("");
}

export function VisibleText({ text, keep }: { text: string; keep?: string }) {
  return (
    <bdi dir="ltr">
      {visibleParts(text, keep).map((part, index) =>
        part.hidden ? (
          <span key={index} className="hidden-char">
            {part.text}
          </span>
        ) : (
          <Fragment key={index}>{part.text}</Fragment>
        ),
      )}
    </bdi>
  );
}
