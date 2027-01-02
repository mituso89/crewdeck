import { useCallback, useEffect, useRef, useState } from "react";

import type { AddedComputer, ComputerView } from "@contract";

import {
  addComputer,
  checkComputer,
  chooseProjectFolder,
  cloneTakenOverProject,
  computers,
  computerSuggestions,
  errorText,
  onComputersChanged,
  removeComputer,
  setComputerCopy,
  setTakenOverFolder,
  takeOverComputer,
} from "./ipc";

export type NotAdded = Extract<AddedComputer, { kind: "notAdded" }>;

export interface ComputerActions {
  list: ComputerView[] | null;
  names: string[];
  error: string | null;
  add: (address: string) => Promise<NotAdded | null>;
  check: (computerId: string) => Promise<void>;
  remove: (computerId: string) => Promise<void>;
  setCopy: (computerId: string, on: boolean) => Promise<void>;
  takeOver: (computerId: string) => Promise<void>;
  chooseFolder: (computerId: string, projectId: string) => Promise<void>;
  cloneProject: (computerId: string, projectId: string) => Promise<void>;
  goOnWithout: (computerId: string, projectId: string, folder: string) => Promise<void>;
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

  const setCopy = useCallback((computerId: string, on: boolean) => show(setComputerCopy(computerId, on)), [show]);
  const takeOver = useCallback((computerId: string) => show(takeOverComputer(computerId)), [show]);
  const inChosenFolder = useCallback(
    async (then: (folder: string) => Promise<ComputerView[]>) => {
      const folder = await chooseProjectFolder();
      if (folder !== null) {
        await show(then(folder));
      }
    },
    [show],
  );
  const chooseFolder = useCallback(
    (computerId: string, projectId: string) =>
      inChosenFolder((folder) => setTakenOverFolder(computerId, projectId, folder, false)),
    [inChosenFolder],
  );
  const cloneProject = useCallback(
    (computerId: string, projectId: string) =>
      inChosenFolder((into) => cloneTakenOverProject(computerId, projectId, into)),
    [inChosenFolder],
  );
  const goOnWithout = useCallback(
    (computerId: string, projectId: string, folder: string) =>
      show(setTakenOverFolder(computerId, projectId, folder, true)),
    [show],
  );

  return {
    list,
    names,
    error,
    add,
    check,
    remove,
    setCopy,
    takeOver,
    chooseFolder,
    cloneProject,
    goOnWithout,
  };
}
