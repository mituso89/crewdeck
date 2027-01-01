import { useCallback } from "react";

import type { CodeHostKind, CodeHostView } from "@contract";

import { useCore } from "./core";
import { useStoreList } from "./useStoreList";

export interface CodeHostActions {
  list: CodeHostView[] | null;
  error: string | null;
  save: (kind: CodeHostKind, address: string, token: string) => Promise<void>;
  remove: (codeHostId: string) => Promise<void>;
}

export function useCodeHosts(): CodeHostActions {
  const core = useCore();
  const { list, error, change } = useStoreList(core.codeHosts);
  const save = useCallback(
    (kind: CodeHostKind, address: string, token: string) => change(core.saveCodeHost({ kind, address, token })),
    [change, core],
  );
  const remove = useCallback((codeHostId: string) => change(core.removeCodeHost(codeHostId)), [change, core]);

  return { list, error, save, remove };
}
