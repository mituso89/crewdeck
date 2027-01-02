import { useCallback } from "react";

import type { CopiesView } from "@contract";

import { useCore } from "./core";
import { useStoreList } from "./useStoreList";

export interface CopyActions {
  view: CopiesView | null;
  error: string | null;
  forget: (deviceId: string) => Promise<void>;
  closeReport: () => Promise<void>;
}

const alone = (view: CopiesView) => [view];

export function useCopies(): CopyActions {
  const core = useCore();
  const read = useCallback(() => core.copies().then(alone), [core]);
  const { list, error, change } = useStoreList(read);
  const forget = useCallback((deviceId: string) => change(core.forgetCopy(deviceId).then(alone)), [change, core]);
  const closeReport = useCallback(() => change(core.closeTakenOver().then(alone)), [change, core]);

  return { view: list?.[0] ?? null, error, forget, closeReport };
}
