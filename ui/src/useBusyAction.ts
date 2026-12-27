import { useState } from "react";

import { errorText } from "./ipc";

export function useBusyAction() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = (work: () => Promise<void>, done: () => void) => {
    setBusy(true);
    setError(null);
    work()
      .then(done)
      .catch((cause: unknown) => setError(errorText(cause)))
      .finally(() => setBusy(false));
  };
  return { busy, error, setError, run };
}
