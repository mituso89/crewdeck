import { useEffect, useState } from "react";

import { remoteAccessProblem } from "./ipc";

export function useRemoteAccess(): string | null {
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    let started = 0;
    let shown = 0;
    let disposed = false;
    const load = () => {
      started += 1;
      const seq = started;
      remoteAccessProblem()
        .then((next) => {
          if (!disposed && seq > shown) {
            shown = seq;
            setProblem(next);
          }
        })
        .catch(() => undefined);
    };
    load();
    window.addEventListener("focus", load);
    return () => {
      disposed = true;
      window.removeEventListener("focus", load);
    };
  }, []);

  return problem;
}
