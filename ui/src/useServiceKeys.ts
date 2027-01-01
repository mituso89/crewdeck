import { useCallback } from "react";

import type { ServiceKey } from "@contract";

import { useCore } from "./core";
import { useStoreList } from "./useStoreList";

export interface ServiceKeyActions {
  list: ServiceKey[] | null;
  error: string | null;
  add: (service: string, name: string, value: string) => Promise<void>;
  replace: (serviceKeyId: string, value: string) => Promise<void>;
  remove: (serviceKeyId: string) => Promise<void>;
}

export function useServiceKeys(): ServiceKeyActions {
  const core = useCore();
  const { list, error, change } = useStoreList(core.serviceKeys);
  const add = useCallback(
    (service: string, name: string, value: string) => change(core.addServiceKey({ service, name, value })),
    [change, core],
  );
  const replace = useCallback(
    (serviceKeyId: string, value: string) => change(core.replaceServiceKey({ serviceKeyId, value })),
    [change, core],
  );
  const remove = useCallback((serviceKeyId: string) => change(core.deleteServiceKey(serviceKeyId)), [change, core]);

  return { list, error, add, replace, remove };
}
