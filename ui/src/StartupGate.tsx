import { useCallback, useEffect, useState } from "react";

import type { StartupView } from "@contract";

import { App } from "./App";
import { retryStartup, startup } from "./ipc";

export function StartupGate() {
  const [view, setView] = useState<StartupView | null>(null);
  const [retrying, setRetrying] = useState(false);
  const [stillBusy, setStillBusy] = useState(false);
  const [startupError, setStartupError] = useState<string | null>(null);
  const [retryError, setRetryError] = useState<string | null>(null);

  useEffect(() => {
    let disposed = false;
    startup()
      .then((next) => {
        if (!disposed) {
          setView(next);
        }
      })
      .catch((cause: unknown) => {
        if (!disposed) {
          setStartupError(errorMessage(cause));
        }
      });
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
        setStartupError(null);
        setStillBusy(next.kind === "busy");
      })
      .catch((cause: unknown) => setRetryError(errorMessage(cause)))
      .finally(() => setRetrying(false));
  }, []);

  if (view?.kind === "ready") {
    return <App />;
  }

  if (view?.kind === "busy" || startupError !== null) {
    const busy = view?.kind === "busy";
    return (
      <main className="win">
        <section className="startup-notice" aria-label="Data folder startup">
          <div className="startup-content">
            <h1>
              {busy ? "crewdeck is already open on this folder" : "crewdeck could not open its data folder"}
            </h1>
            <p className="startup-folder">{busy ? view.folder : startupError}</p>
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

  return <main className="win" />;
}

function errorMessage(cause: unknown): string {
  if (cause instanceof Error) {
    return cause.message;
  }
  if (typeof cause === "object" && cause !== null && "message" in cause) {
    return String(cause.message);
  }
  return String(cause);
}
