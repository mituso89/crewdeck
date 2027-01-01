import { useCallback, useEffect, useMemo, useState } from "react";

import type { WaitingMessage } from "@contract";

import { cancelMessage, errorText, onWaitingMessagesChanged, waitingMessages } from "./ipc";
import { createRefresher } from "./refresher";

export interface WaitingMessagesView {
  list: WaitingMessage[];
  error: string | null;
  cancel: (message: WaitingMessage) => Promise<void>;
}

export function useWaitingMessages(): WaitingMessagesView {
  const [list, setList] = useState<WaitingMessage[]>([]);
  const [error, setError] = useState<string | null>(null);
  const refresher = useMemo(
    () =>
      createRefresher(() =>
        waitingMessages()
          .then((next) => {
            setList(next);
            setError(null);
          })
          .catch((cause: unknown) => setError(errorText(cause))),
      ),
    [],
  );

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    onWaitingMessagesChanged(refresher.request)
      .then((off) => {
        if (disposed) {
          off();
        } else {
          unlisten = off;
        }
      })
      .catch((cause: unknown) => setError(errorText(cause)))
      .finally(refresher.request);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [refresher]);

  const cancel = useCallback(
    async ({ computerId, id }: WaitingMessage) => {
      try {
        await cancelMessage(computerId, id);
      } finally {
        refresher.request();
      }
    },
    [refresher],
  );

  return { list, error, cancel };
}
