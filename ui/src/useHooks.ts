import { useCallback } from "react";

import type { AddHook, Hook } from "@contract";

import { addHook, deleteHook, hooks, setHookEnabled } from "./ipc";
import { useStoreList } from "./useStoreList";

export interface HookActions {
  list: Hook[] | null;
  error: string | null;
  add: (input: AddHook) => Promise<string | null>;
  setEnabled: (hookId: string, on: boolean) => Promise<void>;
  remove: (hookId: string) => Promise<void>;
}

export function useHooks(): HookActions {
  const { list, error, change } = useStoreList(hooks);
  const add = useCallback(
    async (input: AddHook) => {
      const added = addHook(input);
      await change(added.then((answer) => answer.hooks));
      return (await added).signingKey ?? null;
    },
    [change],
  );
  const setEnabled = useCallback(
    (hookId: string, on: boolean) => change(setHookEnabled({ hookId, on })),
    [change],
  );
  const remove = useCallback((hookId: string) => change(deleteHook(hookId)), [change]);

  return { list, error, add, setEnabled, remove };
}
