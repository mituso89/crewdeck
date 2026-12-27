import { useCallback } from "react";

import type { ServiceKey } from "@contract";

import { addServiceKey, deleteServiceKey, replaceServiceKey, serviceKeys } from "./ipc";
import { useStoreList } from "./useStoreList";

export interface ServiceKeyActions {
  list: ServiceKey[] | null;
  error: string | null;
  add: (service: string, name: string, value: string) => Promise<void>;
  replace: (serviceKeyId: string, value: string) => Promise<void>;
  remove: (serviceKeyId: string) => Promise<void>;
}

export function useServiceKeys(): ServiceKeyActions {
  const { list, error, change } = useStoreList(serviceKeys);
  const add = useCallback(
    (service: string, name: string, value: string) => change(addServiceKey({ service, name, value })),
    [change],
  );
  const replace = useCallback(
    (serviceKeyId: string, value: string) => change(replaceServiceKey({ serviceKeyId, value })),
    [change],
  );
  const remove = useCallback((serviceKeyId: string) => change(deleteServiceKey(serviceKeyId)), [change]);

  return { list, error, add, replace, remove };
}
