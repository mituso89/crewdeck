import { useCallback, useEffect, useRef, useState } from "react";

import type { OtherComputer, PictureSupport, Project } from "@contract";

import {
  type DraftAttachment,
  detectType,
  fromBase64,
  isPicture,
  pastedTextName,
  PICTURE_MAX_BYTES,
  roomRefusal,
  sizeLabel,
  sizeRefusal,
  typeRefusal,
} from "./attachments";
import { coreOf } from "./core";
import { clipboardPicture, droppedFiles, errorText } from "./ipc";

export interface AttachmentDraft {
  items: DraftAttachment[];
  problems: string[];
  notice: string | null;
  spoken: string;
  blocked: string | null;
  addFiles: (files: File[]) => void;
  addText: (text: string) => void;
  addFromClipboard: () => void;
  addDropped: () => void;
  remove: (key: string) => void;
  sent: (items: DraftAttachment[]) => void;
}

interface CheckedSupport {
  projectId: string;
  support: PictureSupport;
}

const READING = "crewdeck is still reading an attachment. Send again in a moment.";
const CHECKING = "Checking whether this project's crew agent accepts pictures. Send again in a moment.";
const REFUSED = "Not sent: this project's crew cannot get the picture. The message box says what you can do.";

let nextKey = 0;

function newKey(): string {
  nextKey += 1;
  return `draft-${nextKey}`;
}

export function useAttachments(project: Project | null, computer: OtherComputer | null): AttachmentDraft {
  const { pictureSupport } = coreOf(computer);
  const reachable = computer?.reachable ?? true;
  const [items, setItems] = useState<DraftAttachment[]>([]);
  const [problems, setProblems] = useState<string[]>([]);
  const [spoken, setSpoken] = useState("");
  const [reading, setReading] = useState(0);
  const [checked, setChecked] = useState<CheckedSupport | null>(null);
  const current = useRef<DraftAttachment[]>([]);
  const running = useRef(0);

  const replace = useCallback((next: DraftAttachment[]) => {
    current.current = next;
    setItems(next);
  }, []);

  const add = useCallback(
    (name: string, bytes: Uint8Array, pastedText: boolean): string | null => {
      const mediaType = pastedText ? "text/plain" : detectType(bytes);
      if (bytes.length > 0 && mediaType === null) {
        return typeRefusal(name);
      }
      const item = { key: newKey(), name, mediaType: mediaType ?? "text/plain", bytes, pastedText };
      const refusal = sizeRefusal(name, item.mediaType, bytes.length) ?? roomRefusal(current.current, item);
      if (refusal !== null) {
        return refusal;
      }
      replace([...current.current, item]);
      setSpoken(`Attached ${name}, ${sizeLabel(bytes.length)}`);
      return null;
    },
    [replace],
  );

  const read = useCallback(async (work: () => Promise<string[]>) => {
    setReading((count) => count + 1);
    if (running.current === 0) {
      setProblems([]);
    }
    running.current += 1;
    try {
      const found = await work();
      setProblems((earlier) => [...earlier, ...found]);
    } finally {
      running.current -= 1;
      setReading((count) => count - 1);
    }
  }, []);

  const addFiles = useCallback(
    (files: File[]) => {
      void read(async () => {
        const refused: string[] = [];
        for (const file of files) {
          if (file.size > PICTURE_MAX_BYTES) {
            refused.push(
              `"${file.name}" is ${sizeLabel(file.size)}, and an attachment can be at most ${sizeLabel(PICTURE_MAX_BYTES)}.`,
            );
            continue;
          }
          try {
            const refusal = add(file.name, new Uint8Array(await file.arrayBuffer()), false);
            if (refusal !== null) {
              refused.push(refusal);
            }
          } catch {
            refused.push(`"${file.name}" could not be read. Folders cannot be attached.`);
          }
        }
        return refused;
      });
    },
    [add, read],
  );

  const addText = useCallback(
    (text: string) => {
      const refusal = add(pastedTextName(current.current), new TextEncoder().encode(text), true);
      setProblems(refusal === null ? [] : [refusal]);
    },
    [add],
  );

  const addFromClipboard = useCallback(() => {
    void read(async () => {
      try {
        const { base64 } = await clipboardPicture();
        const refusal = base64 == null ? null : add("Pasted picture", fromBase64(base64), false);
        return refusal === null ? [] : [refusal];
      } catch (cause) {
        return [`The picture could not be pasted. ${errorText(cause)}`];
      }
    });
  }, [add, read]);

  const addDropped = useCallback(() => {
    void read(async () => {
      try {
        const { files, problems: refused } = await droppedFiles();
        const refusals = files.map((file) => add(file.name, fromBase64(file.base64), false));
        return [...refused, ...refusals.filter((refusal) => refusal !== null)];
      } catch (cause) {
        return [`The dropped files could not be read. ${errorText(cause)}`];
      }
    });
  }, [add, read]);

  const remove = useCallback(
    (key: string) => {
      const removed = current.current.find((item) => item.key === key);
      replace(current.current.filter((item) => item.key !== key));
      setProblems([]);
      if (removed) {
        setSpoken(`Removed ${removed.name}`);
      }
    },
    [replace],
  );

  const sent = useCallback(
    (gone: DraftAttachment[]) => {
      replace(current.current.filter((item) => !gone.includes(item)));
      setProblems([]);
      setSpoken("");
    },
    [replace],
  );

  const hasPicture = items.some((item) => isPicture(item.mediaType));
  const projectId = project?.id ?? null;
  const worker = project ? `${project.crewAgent}/${project.workerLocation}` : null;
  useEffect(() => {
    if (!hasPicture || projectId === null) {
      return;
    }
    let stale = false;
    pictureSupport(projectId)
      .catch((cause: unknown): PictureSupport => ({ type: "unknown", reason: errorText(cause) }))
      .then((support) => {
        if (!stale) {
          setChecked({ projectId, support });
        }
      });
    return () => {
      stale = true;
      setChecked(null);
    };
  }, [hasPicture, projectId, worker, pictureSupport, reachable]);

  const support = hasPicture && checked?.projectId === projectId ? checked.support : null;
  const checking = hasPicture && support === null;
  const refused = support?.type === "refused" ? support.reason : null;
  return {
    items,
    problems: refused === null ? problems : [refused, ...problems],
    notice: support?.type === "unknown" ? support.reason : null,
    spoken,
    blocked: reading > 0 ? READING : checking ? CHECKING : refused === null ? null : REFUSED,
    addFiles,
    addText,
    addFromClipboard,
    addDropped,
    remove,
    sent,
  };
}
