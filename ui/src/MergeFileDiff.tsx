import { useEffect, useMemo, useRef } from "react";

import type { DiffLine, MergeFile, MergeFileDiff as FileDiff } from "@contract";

import { useCore } from "./core";
import { FileFacts, FilePath, number } from "./MergeFileList";
import { useLoaded } from "./useLoaded";
import { VisibleText, visibleString } from "./VisibleText";

interface NumberedLine {
  line: DiffLine;
  old: number | null;
  new: number | null;
}

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

export function numberLines(lines: DiffLine[]): NumberedLine[] {
  let before = 1;
  let after = 1;
  return lines.map((line) => {
    switch (line.kind) {
      case "hunk": {
        const found = HUNK.exec(line.text);
        before = found ? Number(found[1]) : before;
        after = found ? Number(found[2]) : after;
        return { line, old: null, new: null };
      }
      case "context":
        return { line, old: before++, new: after++ };
      case "added":
        return { line, old: null, new: after++ };
      case "removed":
        return { line, old: before++, new: null };
      case "noNewline":
        return { line, old: null, new: null };
    }
  });
}

export function cutWords(diff: FileDiff): string | null {
  const left = diff.totalLines - diff.shownLines;
  const long = diff.lines.filter((line) => line.cutCharacters > 0).length;
  const words = [
    left > 0
      ? `Cut: ${number(diff.shownLines)} of ${number(diff.totalLines)} lines of this diff are shown, ${number(left)} are not.`
      : null,
    long > 0 ? `${number(long)} long ${long === 1 ? "line is" : "lines are"} cut where marked.` : null,
  ].filter((part) => part !== null);
  return words.length > 0 ? words.join(" ") : null;
}

function LineText({ line }: { line: DiffLine }) {
  if (line.kind === "noNewline") {
    return <span className="diff-text faint">No line break at the end of the file</span>;
  }
  const text = <VisibleText text={line.text} keep={"\t"} />;
  const cut =
    line.cutCharacters > 0 ? (
      <span className="diff-cut"> {number(line.cutCharacters)} more characters cut</span>
    ) : null;
  switch (line.kind) {
    case "added":
      return (
        <ins className="diff-text">
          {text}
          {cut}
        </ins>
      );
    case "removed":
      return (
        <del className="diff-text">
          {text}
          {cut}
        </del>
      );
    default:
      return (
        <span className="diff-text">
          {text}
          {cut}
        </span>
      );
  }
}

const signs: Partial<Record<DiffLine["kind"], string>> = { added: "+", removed: "-" };

function DiffLines({ diff }: { diff: FileDiff }) {
  const lines = useMemo(() => numberLines(diff.lines), [diff.lines]);
  const cut = cutWords(diff);
  return (
    <>
      {cut && <p className="change-cut">{cut}</p>}
      <div className="diff-lines mono">
        {lines.map(({ line, old, new: current }, index) => (
          <div key={index} className={`diff-line ${line.kind}`}>
            <span className="diff-number">{old}</span>
            <span className="diff-number">{current}</span>
            <span className="diff-sign">{signs[line.kind]}</span>
            <LineText line={line} />
          </div>
        ))}
      </div>
      {cut && <p className="change-cut">{cut}</p>}
    </>
  );
}

function emptyWords(file: MergeFile): string {
  if (file.binary) {
    return "This is a binary file, so there is no text to show.";
  }
  if (file.change === "added") {
    return "This file is empty.";
  }
  if (file.change === "deleted") {
    return "This file was empty.";
  }
  return "The content of this file did not change.";
}

export function MergeFileDiff({
  cardId,
  file,
  onClose,
}: {
  cardId: string;
  file: MergeFile;
  onClose: () => void;
}) {
  const { mergeFileDiff } = useCore();
  const diff = useLoaded(mergeFileDiff, cardId, file.index);
  const bodyRef = useRef<HTMLDivElement>(null);
  useEffect(() => bodyRef.current?.focus(), []);
  return (
    <section className="diff" aria-label={`Diff of ${visibleString(file.path)}`}>
      <div className="diff-head">
        <FilePath file={file} />
        <FileFacts file={file} />
        <button type="button" className="btn small" onClick={onClose}>
          Close diff
        </button>
      </div>
      <div
        ref={bodyRef}
        className="diff-body"
        role="region"
        aria-label={`Lines of ${visibleString(file.path)}`}
        tabIndex={0}
      >
        {diff.state === "loading" && (
          <p className="faint" role="status">
            Reading the diff…
          </p>
        )}
        {diff.state === "failed" && (
          <p className="error" role="alert">
            The diff could not be read: <VisibleText text={diff.reason} />
          </p>
        )}
        {diff.state === "ready" &&
          (diff.value.lines.length > 0 || diff.value.totalLines > 0 ? (
            <DiffLines diff={diff.value} />
          ) : (
            <p className="faint">{emptyWords(file)}</p>
          ))}
      </div>
    </section>
  );
}
