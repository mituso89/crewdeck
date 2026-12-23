import { type ReactNode, useEffect, useState } from "react";

import type { MergeReview } from "@contract";

import { mergeReview } from "./ipc";
import { FindingPlace, findingsSummary, MergeFindings } from "./MergeFindings";
import { VisibleText } from "./VisibleText";

type Loaded<T> = { state: "loading" } | { state: "failed"; reason: string } | { state: "ready"; value: T };

function useLoaded<T>(load: (cardId: string) => Promise<T>, cardId: string): Loaded<T> {
  const [loaded, setLoaded] = useState<Loaded<T>>({ state: "loading" });
  useEffect(() => {
    let live = true;
    load(cardId).then(
      (value) => {
        if (live) {
          setLoaded({ state: "ready", value });
        }
      },
      (cause: unknown) => {
        if (live) {
          setLoaded({ state: "failed", reason: cause instanceof Error ? cause.message : String(cause) });
        }
      },
    );
    return () => {
      live = false;
    };
  }, [load, cardId]);
  return loaded;
}

function FindingsLine({ review }: { review: Loaded<MergeReview | null> }) {
  if (review.state === "loading") {
    return <p className="change-line faint">Reading the review…</p>;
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

export function MergeChange({
  cardId,
  maximized,
  children,
}: {
  cardId: string;
  maximized: boolean;
  children: ReactNode;
}) {
  const review = useLoaded(mergeReview, cardId);
  const side = maximized && review.state === "ready" ? review.value : null;
  return (
    <div className={maximized ? "change large" : "change"}>
      {side && (
        <div className="change-side">
          <MergeFindings review={side} />
        </div>
      )}
      <div className="change-main">{children}</div>
      {!side && <FindingsLine review={review} />}
    </div>
  );
}
