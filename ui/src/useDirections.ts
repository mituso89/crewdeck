import { useCallback } from "react";

import type { Direction } from "@contract";

import { useCore } from "./core";
import { useStoreList } from "./useStoreList";

export interface DirectionActions {
  list: Direction[] | null;
  error: string | null;
  add: (projectId: string | null, text: string) => Promise<void>;
  update: (directionId: string, projectId: string | null, text: string) => Promise<void>;
  remove: (directionId: string) => Promise<void>;
}

export function useDirections(): DirectionActions {
  const core = useCore();
  const { list, error, change } = useStoreList(core.directions);
  const add = useCallback(
    (projectId: string | null, text: string) => change(core.addDirection({ projectId, text })),
    [change, core],
  );
  const update = useCallback(
    (directionId: string, projectId: string | null, text: string) =>
      change(core.updateDirection({ directionId, projectId, text })),
    [change, core],
  );
  const remove = useCallback((directionId: string) => change(core.deleteDirection(directionId)), [change, core]);

  return { list, error, add, update, remove };
}
