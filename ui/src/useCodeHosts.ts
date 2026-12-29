import { useCallback } from "react";

import type { CodeHostKind, CodeHostView } from "@contract";

import { codeHosts, removeCodeHost, saveCodeHost } from "./ipc";
import { useStoreList } from "./useStoreList";

export interface CodeHostActions {
  list: CodeHostView[] | null;
  error: string | null;
  save: (kind: CodeHostKind, address: string, token: string) => Promise<void>;
  remove: (codeHostId: string) => Promise<void>;
}

export function useCodeHosts(): CodeHostActions {
  const { list, error, change } = useStoreList(codeHosts);
  const save = useCallback(
    (kind: CodeHostKind, address: string, token: string) => change(saveCodeHost({ kind, address, token })),
    [change],
  );
  const remove = useCallback((codeHostId: string) => change(removeCodeHost(codeHostId)), [change]);

  return { list, error, save, remove };
}
