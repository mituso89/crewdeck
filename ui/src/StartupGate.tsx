import { useCallback, useEffect, useState } from "react";

import type { StartupView } from "@contract";

import { App } from "./App";
import { errorText, retryStartup, startup } from "./ipc";
import { UpdatesRow } from "./SettingsUpdates";

export function StartupGate() {
  const [view, setView] = useState<StartupView | null>(null);
  const [retrying, setRetrying] = useState(false);
  const [stillBusy, setStillBusy] = useState(false);
  const [retryError, setRetryError] = useState<string | null>(null);

  useEffect(() => {
    let disposed = false;
    startup()
      .then((next) => {
        if (!disposed) {
          setView(next);
        }
      })
      .catch(() => {});
    return () => {
      disposed = true;
    };
  }, []);

  const retry = useCallback(() => {
    setRetrying(true);
    setStillBusy(false);
    setRetryError(null);
    retryStartup()
      .then((next) => {
        setView(next);
        setStillBusy(next.kind === "busy");
      })
      .catch((cause: unknown) => setRetryError(errorText(cause)))
      .finally(() => setRetrying(false));
  }, []);

  if (view?.kind === "ready") {
    return <App />;
  }

  if (view?.kind === "busy") {
    return (
      <main className="win">
        <section className="startup-notice" aria-label="Data folder startup">
          <div className="startup-content">
            <h1>crewdeck is already open on this folder</h1>
            <p className="startup-folder">{view.folder}</p>
            <button type="button" className="btn primary" onClick={retry} disabled={retrying}>
              {retrying ? "Retrying" : "Retry"}
            </button>
            {retryError && !retrying ? (
              <p className="startup-still">{retryError}</p>
            ) : (
              stillBusy && !retrying && <p className="startup-still">Still in use</p>
            )}
          </div>
        </section>
      </main>
    );
  }

  if (view?.kind === "newerData") {
    return (
      <main className="win">
        <section className="startup-notice" aria-label="Data folder startup">
          <div className="startup-content">
            <h1>A newer crewdeck made the data in this folder</h1>
            <p className="startup-folder">{view.folder}</p>
            <p>This crewdeck is too old to open it, and changed nothing. Update it first.</p>
            <UpdatesRow />
          </div>
        </section>
      </main>
    );
  }

  return <main className="win" />;
}
