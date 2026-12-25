import { useCallback } from "react";

import type { Direction } from "@contract";

import { addDirection, deleteDirection, directions, updateDirection } from "./ipc";
import { useStoreList } from "./useStoreList";

export interface DirectionActions {
  list: Direction[] | null;
  error: string | null;
  add: (projectId: string | null, text: string) => Promise<void>;
  update: (directionId: string, projectId: string | null, text: string) => Promise<void>;
  remove: (directionId: string) => Promise<void>;
}

export function useDirections(): DirectionActions {
  const { list, error, change } = useStoreList(directions);
  const add = useCallback(
    (projectId: string | null, text: string) => change(addDirection({ projectId, text })),
    [change],
  );
  const update = useCallback(
    (directionId: string, projectId: string | null, text: string) =>
      change(updateDirection({ directionId, projectId, text })),
    [change],
  );
  const remove = useCallback((directionId: string) => change(deleteDirection(directionId)), [change]);

  return { list, error, add, update, remove };
}
