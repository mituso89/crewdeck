import { Fragment } from "react";

interface InlinePart {
  text: string;
  code: boolean;
}

function backtickRunEnd(text: string, start: number): number {
  let end = start;
  while (end < text.length && text[end] === "`") {
    end += 1;
  }
  return end;
}

function closingRun(text: string, start: number, run: number): number {
  let scan = start;
  while (scan < text.length) {
    const next = text.indexOf("`", scan);
    if (next === -1) {
      return -1;
    }
    const end = backtickRunEnd(text, next);
    if (end - next === run) {
      return next;
    }
    scan = end;
  }
  return -1;
}

function inlineCodeParts(text: string): InlinePart[] {
  const parts: InlinePart[] = [];
  let plain = "";
  let index = 0;
  const flushPlain = () => {
    if (plain.length > 0) {
      parts.push({ text: plain, code: false });
      plain = "";
    }
  };
  while (index < text.length) {
    if (text[index] !== "`") {
      plain += text[index];
      index += 1;
      continue;
    }
    const runEnd = backtickRunEnd(text, index);
    const run = runEnd - index;
    const close = closingRun(text, runEnd, run);
    if (run === 1 && close !== -1) {
      flushPlain();
      parts.push({ text: text.slice(runEnd, close), code: true });
      index = close + 1;
    } else if (close !== -1) {
      plain += text.slice(index, close + run);
      index = close + run;
    } else {
      plain += text.slice(index, runEnd);
      index = runEnd;
    }
  }
  flushPlain();
  return parts;
}

export function InlineText({ text }: { text: string }) {
  return inlineCodeParts(text).map((part, index) =>
    part.code ? <code key={index}>{part.text}</code> : <Fragment key={index}>{part.text}</Fragment>,
  );
}
