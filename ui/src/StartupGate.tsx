import { useCallback, useEffect, useState } from "react";

import type { StartupView } from "@contract";

import { App } from "./App";
import { retryStartup, startup } from "./ipc";

export function StartupGate() {
  const [view, setView] = useState<StartupView | null>(null);
  const [retrying, setRetrying] = useState(false);
  const [stillBusy, setStillBusy] = useState(false);

  useEffect(() => {
    let disposed = false;
    startup().then((next) => {
      if (!disposed) {
        setView(next);
      }
    });
    return () => {
      disposed = true;
    };
  }, []);

  const retry = useCallback(() => {
    setRetrying(true);
    setStillBusy(false);
    retryStartup()
      .then((next) => {
        setView(next);
        setStillBusy(next.kind === "busy");
      })
      .finally(() => setRetrying(false));
  }, []);

  if (view?.kind === "ready") {
    return <App />;
  }

  if (view?.kind === "busy") {
    return (
      <main className="win">
        <section className="startup-notice" aria-label="Data folder busy">
          <h1>crewdeck is already open on this folder</h1>
          <p className="startup-folder">{view.folder}</p>
          <button type="button" className="btn primary" onClick={retry} disabled={retrying}>
            {retrying ? "Retrying" : "Retry"}
          </button>
          {stillBusy && !retrying && <p className="startup-still">Still in use</p>}
        </section>
      </main>
    );
  }

  return <main className="win" />;
}
