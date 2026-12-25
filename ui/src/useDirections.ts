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
  const { list, error, show } = useStoreList(directions);
  const add = useCallback(
    (projectId: string | null, text: string) => show(addDirection({ projectId, text })),
    [show],
  );
  const update = useCallback(
    (directionId: string, projectId: string | null, text: string) =>
      show(updateDirection({ directionId, projectId, text })),
    [show],
  );
  const remove = useCallback((directionId: string) => show(deleteDirection(directionId)), [show]);

  return { list, error, add, update, remove };
}
