import { useContext, useEffect, useState } from "react";

import { OthersContext } from "./others";

export type Loaded<T> = { state: "loading" } | { state: "failed"; reason: string } | { state: "ready"; value: T };

export function useLoaded<T>(load: (cardId: string, index: number) => Promise<T>, cardId: string, index = 0): Loaded<T> {
  const [loaded, setLoaded] = useState<Loaded<T>>({ state: "loading" });
  const reachable = useContext(OthersContext).of(cardId)?.reachable ?? true;
  useEffect(() => {
    let live = true;
    load(cardId, index).then(
      (value) => {
        if (live) {
          setLoaded({ state: "ready", value });
        }
      },
      (cause: unknown) => {
        if (live) {
          const reason = cause instanceof Error ? cause.message : String(cause);
          setLoaded((shown) => (!reachable && shown.state === "ready" ? shown : { state: "failed", reason }));
        }
      },
    );
    return () => {
      live = false;
    };
  }, [load, cardId, index, reachable]);
  return loaded;
}
