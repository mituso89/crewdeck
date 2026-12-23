import type { FileChange, FileNote, MergeFile, MergeFiles } from "@contract";

import { VisibleText, visibleString } from "./VisibleText";

const changeWords: Record<FileChange, string> = {
  added: "added",
  modified: "modified",
  deleted: "deleted",
  renamed: "renamed",
  typeChanged: "type changed",
};

const noteWords: Record<FileNote, string> = {
  nowExecutable: "now executable",
  noLongerExecutable: "no longer executable",
  symbolicLink: "symbolic link",
  submodule: "submodule",
};

const SECRET_WORDS = "may hold secrets";

export function number(value: number): string {
  return value.toLocaleString("en-US");
}

export function filesCount(count: number): string {
  return `${number(count)} ${count === 1 ? "file" : "files"}`;
}

export function LineCounts({ added, removed }: { added: number; removed: number }) {
  return (
    <span className="line-counts mono">
      <span className="added">
        +{number(added)}
        <span className="sr-only"> lines added</span>
      </span>{" "}
      <span className="removed">
        -{number(removed)}
        <span className="sr-only"> lines removed</span>
      </span>
    </span>
  );
}

function fileFacts(file: MergeFile): string {
  return [changeWords[file.change], file.binary ? "binary" : null, file.note ? noteWords[file.note] : null]
    .filter((word) => word !== null)
    .join(" · ");
}

export function FilePath({ file }: { file: MergeFile }) {
  return (
    <span className="file-path mono">
      {file.oldPath && (
        <>
          <VisibleText text={file.oldPath} /> {"\u2192"}{" "}
        </>
      )}
      <VisibleText text={file.path} />
    </span>
  );
}

export function FileFacts({ file }: { file: MergeFile }) {
  return (
    <span className="file-facts">
      <span>{fileFacts(file)}</span>
      {!file.binary && <LineCounts added={file.added} removed={file.removed} />}
      {file.secret && <span className="file-secret">{SECRET_WORDS}</span>}
    </span>
  );
}

export function MergeFileList({
  files,
  openIndex,
  onOpen,
}: {
  files: MergeFiles;
  openIndex: number | null;
  onOpen: (index: number) => void;
}) {
  const left = files.total - files.files.length;
  return (
    <section className="change-files" aria-label="Changed files">
      <h4>
        {filesCount(files.total)} changed <LineCounts added={files.added} removed={files.removed} />
      </h4>
      <ul>
        {files.files.map((file) => (
          <li key={file.index}>
            <button
              type="button"
              className="file-row"
              data-file={file.index}
              aria-expanded={file.index === openIndex}
              onClick={() => onOpen(file.index)}
            >
              <FilePath file={file} />
              <FileFacts file={file} />
            </button>
          </li>
        ))}
      </ul>
      {left > 0 && (
        <p className="change-cut">
          The first {number(files.files.length)} files are listed. {number(left)} more are not shown.
        </p>
      )}
    </section>
  );
}

export function secretSummary(files: MergeFiles): string | null {
  const first = files.files.find((file) => file.secret);
  if (!first) {
    return null;
  }
  const more = files.secrets - 1;
  return `${visibleString(first.path)}${more > 0 ? ` and ${number(more)} more` : ""} ${SECRET_WORDS}`;
}
