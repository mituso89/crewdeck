import { createContext, type ReactNode, useContext } from "react";

import type { NotificationsChanged, OtherComputer } from "@contract";

import * as ipc from "./ipc";
import { OthersContext } from "./others";

export interface Core extends ipc.CoreRequests {
  onStoreChanged: (handler: () => void) => Promise<() => void>;
  onNotificationsChanged: (handler: (change: NotificationsChanged) => void) => Promise<() => void>;
  checkNotifications: () => Promise<void>;
}

const thisCore: Core = ipc;

const otherCores = new Map<string, Core>();

function otherCore(computerId: string): Core {
  const known = otherCores.get(computerId);
  if (known) {
    return known;
  }
  const core: Core = {
    ...ipc.requestsToComputer(computerId),
    onStoreChanged: (handler) => ipc.onOtherComputersChanged(handler),
    onNotificationsChanged: () => Promise.resolve(() => undefined),
    checkNotifications: () => Promise.resolve(),
  };
  otherCores.set(computerId, core);
  return core;
}

export function coreOf(computer: OtherComputer | null): Core {
  return computer === null ? thisCore : otherCore(computer.id);
}

const CoreContext = createContext<Core>(thisCore);

export function useCore(): Core {
  return useContext(CoreContext);
}

export function CoreOf({ computer, children }: { computer: OtherComputer | null; children: ReactNode }) {
  return <CoreContext.Provider value={coreOf(computer)}>{children}</CoreContext.Provider>;
}

export function AtItsComputer({ id, children }: { id: string; children: ReactNode }) {
  return <CoreOf computer={useContext(OthersContext).of(id)}>{children}</CoreOf>;
}
