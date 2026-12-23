import { useEffect, useState } from "react";

import type { Snapshot } from "@contract";

import { firstStart } from "./ipc";

export function useFirstStart(snap: Snapshot | null): boolean {
  const [guiding, setGuiding] = useState(false);

  useEffect(() => {
    let live = true;
    firstStart()
      .then((first) => {
        if (live) {
          setGuiding(first);
        }
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, []);

  const taskGiven = snap !== null && (snap.tasks.length > 0 || snap.exchange !== null);
  if (guiding && taskGiven) {
    setGuiding(false);
  }
  return guiding && !taskGiven;
}
