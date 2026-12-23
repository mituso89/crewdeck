import type { MergeReview, ReviewFinding } from "@contract";

import { VisibleText } from "./VisibleText";

export function findingsSummary(review: MergeReview): string {
  if (!review.reviewed) {
    return "No review of this commit";
  }
  const count = review.findings.length;
  return count === 0 ? "No findings" : `${count} ${count === 1 ? "finding" : "findings"}`;
}

export function FindingPlace({ finding }: { finding: ReviewFinding }) {
  return (
    <span className="finding-place mono">
      <VisibleText text={finding.line ? `${finding.file}:${finding.line}` : finding.file} />
    </span>
  );
}

export function MergeFindings({ review }: { review: MergeReview }) {
  return (
    <section className="change-findings" aria-label="Review findings" tabIndex={0}>
      <h4>Review findings</h4>
      {review.findings.length === 0 ? (
        <p className="faint">{findingsSummary(review)}.</p>
      ) : (
        <ul>
          {review.findings.map((finding, index) => (
            <li key={index}>
              <div className="finding-head">
                <FindingPlace finding={finding} />
              </div>
              <p className="finding-note">
                <VisibleText text={finding.note} keep={"\n\t"} />
              </p>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
