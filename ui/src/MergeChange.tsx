import { type ReactNode, useEffect, useRef } from "react";

import type { MergeFiles, MergeReview } from "@contract";

import { mergeFiles, mergeReview } from "./ipc";
import { filesCount, LineCounts, MergeFileList, secretSummary } from "./MergeFileList";
import { FindingPlace, findingsSummary, MergeFindings } from "./MergeFindings";
import { ariaKeys, KeyTip, useShortcuts } from "./Shortcuts";
import { type Loaded, useLoaded } from "./useLoaded";
import { VisibleText } from "./VisibleText";

function FindingsLine({ review }: { review: Loaded<MergeReview | null> }) {
  if (review.state === "loading") {
    return <p className="change-line faint">Reading the review{"\u2026"}</p>;
  }
  if (review.state === "failed") {
    return (
      <p className="change-line error">
        The review could not be read: <VisibleText text={review.reason} />
      </p>
    );
  }
  if (review.value === null) {
    return null;
  }
  const first = review.value.findings.at(0);
  return (
    <p className="change-line">
      <b>{findingsSummary(review.value)}</b>
      {first && (
        <>
          {" "}
          <FindingPlace finding={first} /> <VisibleText text={first.note} />
        </>
      )}
    </p>
  );
}

function FilesLine({ files, onOpen }: { files: Loaded<MergeFiles | null>; onOpen: () => void }) {
  const { clicked, hint } = useShortcuts();
  const secrets = files.state === "ready" && files.value ? secretSummary(files.value) : null;
  return (
    <div className="change-bar">
      <p className={files.state === "failed" ? "change-line error" : "change-line"}>
        {files.state === "loading" && "Reading the change\u2026"}
        {files.state === "failed" && (
          <>
            The files could not be read: <VisibleText text={files.reason} />
          </>
        )}
        {files.state === "ready" && files.value && (
          <>
            {secrets && <span className="file-secret">{secrets}</span>} <b>{filesCount(files.value.total)}</b>{" "}
            <LineCounts added={files.value.added} removed={files.value.removed} />
          </>
        )}
      </p>
      <button
        type="button"
        className="btn small change-open"
        aria-keyshortcuts={ariaKeys(hint("card.maximize"))}
        onClick={(event) => {
          clicked("card.maximize", event);
          onOpen();
        }}
      >
        See the change
        <KeyTip id="card.maximize" />
      </button>
    </div>
  );
}

export function MergeChange({
  cardId,
  maximized,
  onOpen,
  children,
}: {
  cardId: string;
  maximized: boolean;
  onOpen: () => void;
  children: ReactNode;
}) {
  const review = useLoaded(mergeReview, cardId);
  const files = useLoaded(mergeFiles, cardId);
  const root = useRef<HTMLDivElement>(null);
  const opened = useRef(false);
  const local = !(review.state === "ready" && review.value === null);

  useEffect(() => {
    if (!opened.current) {
      return;
    }
    opened.current = maximized;
    root.current?.querySelector<HTMLElement>(maximized ? ".change-side" : ".change-open")?.focus();
  }, [maximized]);

  return (
    <div ref={root} className={maximized ? "change large" : "change"}>
      {maximized && local && (
        <div className="change-side" role="group" aria-label="The change" tabIndex={-1}>
          {review.state === "ready" && review.value ? (
            <MergeFindings review={review.value} />
          ) : (
            <FindingsLine review={review} />
          )}
          {files.state === "ready" && files.value && <MergeFileList files={files.value} />}
          {files.state === "loading" && <p className="faint">Reading the change{"\u2026"}</p>}
          {files.state === "failed" && (
            <p className="error">
              The files could not be read: <VisibleText text={files.reason} />
            </p>
          )}
        </div>
      )}
      <div className="change-main">{children}</div>
      {!maximized && local && (
        <>
          <FindingsLine review={review} />
          <FilesLine
            files={files}
            onOpen={() => {
              opened.current = true;
              onOpen();
            }}
          />
        </>
      )}
    </div>
  );
}
