import { describe, expect, it } from "vitest";

import { createRefresher } from "./refresher";

function deferred() {
  let resolve!: () => void;
  let reject!: (cause: unknown) => void;
  const promise = new Promise<void>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function flush() {
  await new Promise((resolve) => setTimeout(resolve, 0));
}

describe("createRefresher", () => {
  it("loads once for an idle request", async () => {
    let loads = 0;
    const refresher = createRefresher(() => {
      loads += 1;
      return Promise.resolve();
    });
    refresher.request();
    await flush();
    expect(loads).toBe(1);
  });

  it("runs exactly one extra load for repeated requests during a flight", async () => {
    let loads = 0;
    const gates: (() => void)[] = [];
    const refresher = createRefresher(() => {
      loads += 1;
      const gate = deferred();
      gates.push(gate.resolve);
      return gate.promise;
    });
    refresher.request();
    expect(loads).toBe(1);
    refresher.request();
    refresher.request();
    refresher.request();
    gates[0]();
    await flush();
    expect(loads).toBe(2);
    gates[1]();
    await flush();
    expect(loads).toBe(2);
  });

  it("still reruns after a rejection", async () => {
    let loads = 0;
    const gates: { resolve: () => void; reject: (cause: unknown) => void }[] = [];
    const refresher = createRefresher(() => {
      loads += 1;
      const gate = deferred();
      gates.push(gate);
      return gate.promise;
    });
    refresher.request();
    refresher.request();
    gates[0].reject(new Error("failed"));
    await flush();
    expect(loads).toBe(2);
    gates[1].resolve();
    await flush();
    expect(loads).toBe(2);
    refresher.request();
    expect(loads).toBe(3);
  });
});
