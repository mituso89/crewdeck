import { useCallback, useEffect, useRef, useState } from "react";

import { useCore } from "./core";
import { errorText } from "./ipc";

export function useStoreList<T>(read: () => Promise<T[]>) {
  const { onStoreChanged } = useCore();
  const [list, setList] = useState<T[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const started = useRef(0);
  const shown = useRef(0);

  const next = useCallback(() => {
    started.current += 1;
    return started.current;
  }, []);

  const show = useCallback((seq: number, answer: T[]) => {
    if (seq > shown.current) {
      shown.current = seq;
      setList(answer);
      setError(null);
    }
  }, []);

  const change = useCallback(
    async (pending: Promise<T[]>) => {
      const answer = await pending;
      show(next(), answer);
    },
    [next, show],
  );

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const load = () => {
      const seq = next();
      read()
        .then((answer) => show(seq, answer))
        .catch((cause: unknown) => {
          if (!disposed && seq > shown.current) {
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
  }, [next, show, read, onStoreChanged]);

  return { list, error, change };
}
