import { useCallback, useEffect, useRef, useState } from "react";

import type { AddedComputer, ComputerView } from "@contract";

import { addComputer, checkComputer, computers, computerSuggestions, errorText, onComputersChanged, removeComputer } from "./ipc";

export type NotAdded = Extract<AddedComputer, { kind: "notAdded" }>;

export interface ComputerActions {
  list: ComputerView[] | null;
  names: string[];
  error: string | null;
  add: (address: string) => Promise<NotAdded | null>;
  check: (computerId: string) => Promise<void>;
  remove: (computerId: string) => Promise<void>;
}

export function useComputers(): ComputerActions {
  const [list, setList] = useState<ComputerView[] | null>(null);
  const [names, setNames] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const started = useRef(0);
  const shown = useRef(0);

  const show = useCallback(async (pending: Promise<ComputerView[]>) => {
    started.current += 1;
    const seq = started.current;
    const answer = await pending;
    if (seq > shown.current) {
      shown.current = seq;
      setList(answer);
      setError(null);
    }
  }, []);

  const loadNames = useCallback(() => {
    computerSuggestions()
      .then(setNames)
      .catch(() => setNames([]));
  }, []);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const fail = (cause: unknown) => {
      if (!disposed) {
        setError(errorText(cause));
      }
    };
    const load = () => {
      show(computers()).catch(fail);
    };
    onComputersChanged(load)
      .then((off) => {
        if (disposed) {
          off();
        } else {
          unlisten = off;
        }
      })
      .catch(fail);
    load();
    loadNames();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [show, loadNames]);

  const add = useCallback(
    async (address: string) => {
      const added = await addComputer({ address });
      if (added.kind === "notAdded") {
        return added;
      }
      await show(computers());
      loadNames();
      return null;
    },
    [show, loadNames],
  );
  const check = useCallback((computerId: string) => show(checkComputer(computerId)), [show]);
  const remove = useCallback(
    async (computerId: string) => {
      await show(removeComputer(computerId));
      loadNames();
    },
    [show, loadNames],
  );

  return { list, names, error, add, check, remove };
}
