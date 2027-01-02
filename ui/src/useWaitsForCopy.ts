import { useEffect, useState } from "react";

import { onMoveWaitsForCopy } from "./ipc";

export function useWaitsForCopy(taskId: string): boolean {
  const [waiting, setWaiting] = useState<string | null>(null);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    onMoveWaitsForCopy((event) => setWaiting(event.taskId ?? null))
      .then((off) => {
        if (disposed) {
          off();
        } else {
          unlisten = off;
        }
      })
      .catch(() => {});
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  return waiting === taskId;
}
