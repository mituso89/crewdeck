import { useCallback } from "react";

import type { AddHook, Hook } from "@contract";

import { useCore } from "./core";
import { useStoreList } from "./useStoreList";

export interface HookActions {
  list: Hook[] | null;
  error: string | null;
  add: (input: AddHook) => Promise<string | null>;
  setEnabled: (hookId: string, on: boolean) => Promise<void>;
  remove: (hookId: string) => Promise<void>;
}

export function useHooks(): HookActions {
  const core = useCore();
  const { list, error, change } = useStoreList(core.hooks);
  const add = useCallback(
    async (input: AddHook) => {
      const added = core.addHook(input);
      await change(added.then((answer) => answer.hooks));
      return (await added).signingKey ?? null;
    },
    [change, core],
  );
  const setEnabled = useCallback(
    (hookId: string, on: boolean) => change(core.setHookEnabled({ hookId, on })),
    [change, core],
  );
  const remove = useCallback((hookId: string) => change(core.deleteHook(hookId)), [change, core]);

  return { list, error, add, setEnabled, remove };
}
