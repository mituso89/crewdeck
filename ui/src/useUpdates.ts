import { useCallback, useEffect, useRef, useState } from "react";

import type { UpdateView } from "@contract";

import { checkForUpdate, errorText, installUpdate, onUpdateChanged, updateView } from "./ipc";

export interface UpdateActions {
  view: UpdateView | null;
  error: string | null;
  check: () => void;
  install: () => void;
}

export function useUpdates(): UpdateActions {
  const [view, setView] = useState<UpdateView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const announced = useRef(0);

  const run = useCallback((command: () => Promise<UpdateView>) => {
    const before = announced.current;
    setError(null);
    command()
      .then((next) => {
        if (announced.current === before) {
          setView(next);
        }
      })
      .catch((cause: unknown) => setError(errorText(cause)));
  }, []);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    onUpdateChanged((next) => {
      announced.current += 1;
      setView(next);
    })
      .then((off) => {
        if (disposed) {
          off();
        } else {
          unlisten = off;
        }
      })
      .catch((cause: unknown) => setError(errorText(cause)));
    run(updateView);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [run]);

  const check = useCallback(() => run(checkForUpdate), [run]);
  const install = useCallback(() => run(installUpdate), [run]);

  return { view, error, check, install };
}
