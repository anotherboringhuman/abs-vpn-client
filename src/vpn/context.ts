// Доступ экранов к VpnClient: клиент кладётся в контекст один раз в App.
import { createContext, useContext, useSyncExternalStore } from 'react';
import type { Snapshot, VpnClient } from './types';

export const VpnContext = createContext<VpnClient | null>(null);

export function useClient(): VpnClient {
  const client = useContext(VpnContext);
  if (!client) throw new Error('VpnContext is missing');
  return client;
}

/** Снимок состояния; экран перерисуется, когда он поменяется. */
export function useSnapshot(): Snapshot {
  const client = useClient();
  return useSyncExternalStore(client.subscribe, client.getSnapshot);
}
