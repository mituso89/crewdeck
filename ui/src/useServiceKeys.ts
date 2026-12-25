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
  const { list, error, show } = useStoreList(serviceKeys);
  const add = useCallback(
    (service: string, name: string, value: string) => show(addServiceKey({ service, name, value })),
    [show],
  );
  const replace = useCallback(
    (serviceKeyId: string, value: string) => show(replaceServiceKey({ serviceKeyId, value })),
    [show],
  );
  const remove = useCallback((serviceKeyId: string) => show(deleteServiceKey(serviceKeyId)), [show]);

  return { list, error, add, replace, remove };
}
