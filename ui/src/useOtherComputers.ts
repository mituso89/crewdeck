import { useEffect, useState } from "react";

import type { OtherComputer } from "@contract";

import { onOtherComputersChanged, otherComputers } from "./ipc";
import { createRefresher } from "./refresher";

const NONE: OtherComputer[] = [];

export function useOtherComputers(): OtherComputer[] {
  const [list, setList] = useState<OtherComputer[]>(NONE);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const refresher = createRefresher(() =>
      otherComputers().then((next) => {
        if (!disposed) {
          setList(next);
        }
      }),
    );
    onOtherComputersChanged(refresher.request)
      .then((off) => {
        if (disposed) {
          off();
        } else {
          unlisten = off;
        }
      })
      .catch(() => {})
      .finally(refresher.request);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  return list;
}
