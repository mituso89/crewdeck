import { useCallback, useEffect, useRef, useState } from "react";

import { errorText, onStoreChanged } from "./ipc";

export function useStoreList<T>(read: () => Promise<T[]>) {
  const [list, setList] = useState<T[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const started = useRef(0);
  const shown = useRef(0);

  const show = useCallback(async (pending: Promise<T[]>) => {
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
      show(read()).catch((cause: unknown) => {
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
  }, [show, read]);

  return { list, error, show };
}
