import { useEffect, useState } from "react";

export type Loaded<T> = { state: "loading" } | { state: "failed"; reason: string } | { state: "ready"; value: T };

export function useLoaded<T>(load: (cardId: string) => Promise<T>, cardId: string): Loaded<T> {
  const [loaded, setLoaded] = useState<Loaded<T>>({ state: "loading" });
  useEffect(() => {
    let live = true;
    load(cardId).then(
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
  }, [load, cardId]);
  return loaded;
}
