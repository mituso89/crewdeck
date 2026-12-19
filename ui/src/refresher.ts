export function createRefresher(load: () => Promise<void>): { request: () => void } {
  let inFlight = false;
  let dirty = false;
  const run = () => {
    inFlight = true;
    dirty = false;
    load()
      .catch(() => {})
      .finally(() => {
        inFlight = false;
        if (dirty) {
          run();
        }
      });
  };
  return {
    request: () => {
      if (inFlight) {
        dirty = true;
        return;
      }
      run();
    },
  };
}
