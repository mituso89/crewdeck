import { useEffect, useState } from "react";

import { onComputersChanged, remoteAccessProblem } from "./ipc";

const LOOK_EVERY_MS = 10_000;

export function useRemoteAccess(): string | null {
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    let started = 0;
    let shown = 0;
    let disposed = false;
    let unlisten: (() => void) | undefined;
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
    const looking = window.setInterval(load, LOOK_EVERY_MS);
    onComputersChanged(load)
      .then((off) => {
        if (disposed) {
          off();
        } else {
          unlisten = off;
        }
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      window.removeEventListener("focus", load);
      window.clearInterval(looking);
      unlisten?.();
    };
  }, []);

  return problem;
}
