import { useCallback, useEffect, useRef, useState } from "react";

import type { Direction } from "@contract";

import { addDirection, deleteDirection, directions, errorText, onStoreChanged, updateDirection } from "./ipc";

export interface DirectionActions {
  list: Direction[] | null;
  error: string | null;
  add: (projectId: string | null, text: string) => Promise<void>;
  update: (directionId: string, projectId: string | null, text: string) => Promise<void>;
  remove: (directionId: string) => Promise<void>;
}

export function useDirections(): DirectionActions {
  const [list, setList] = useState<Direction[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const started = useRef(0);
  const shown = useRef(0);

  const show = useCallback(async (pending: Promise<Direction[]>) => {
    started.current += 1;
    const seq = started.current;
    const next = await pending;
    if (seq > shown.current) {
      shown.current = seq;
      setList(next);
      setError(null);
    }
  }, []);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const load = () => {
      show(directions()).catch((cause: unknown) => {
        if (!disposed) {
          setError(errorText(cause));
        }
      });
    };
    onStoreChanged(load)
      .then((off) => {
        if (disposed) {
          off();
        } else {
          unlisten = off;
        }
      })
      .catch((cause: unknown) => setError(errorText(cause)));
    load();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [show]);

  const add = useCallback(
    (projectId: string | null, text: string) => show(addDirection({ projectId, text })),
    [show],
  );
  const update = useCallback(
    (directionId: string, projectId: string | null, text: string) =>
      show(updateDirection({ directionId, projectId, text })),
    [show],
  );
  const remove = useCallback((directionId: string) => show(deleteDirection(directionId)), [show]);

  return { list, error, add, update, remove };
}
