import { useEffect, useState } from "react";

export type Loaded<T> = { state: "loading" } | { state: "failed"; reason: string } | { state: "ready"; value: T };

export function useLoaded<T>(load: (cardId: string, index: number) => Promise<T>, cardId: string, index = 0): Loaded<T> {
  const [loaded, setLoaded] = useState<Loaded<T>>({ state: "loading" });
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
          setLoaded({ state: "failed", reason: cause instanceof Error ? cause.message : String(cause) });
        }
      },
    );
    return () => {
      live = false;
    };
  }, [load, cardId, index]);
  return loaded;
}
