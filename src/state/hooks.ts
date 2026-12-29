// Общие хуки экранов: вид (телефон или ПК), текущее время для таймеров, названия серверов.
import { createContext, useCallback, useContext, useEffect, useState } from 'react';
import { config } from '../config';
import { useI18n } from '../i18n';
import type { Platform } from '../platform';
import type { ServerView } from '../components/ServerRow';
import type { Latency, Server, Snapshot, Theme } from '../vpn/types';
import { protocolName, serverName } from './format';

export interface Layout {
  /** phone — вкладки снизу, desktop — меню слева 220px. */
  kind: 'phone' | 'desktop';
  platform: Platform;
}

export const LayoutContext = createContext<Layout>({ kind: 'desktop', platform: 'windows' });

export function useLayout(): Layout {
  return useContext(LayoutContext);
}

function useMedia(query: string): boolean {
  const [on, setOn] = useState(() => window.matchMedia(query).matches);
  useEffect(() => {
    const mq = window.matchMedia(query);
    const onChange = () => {
      setOn(mq.matches);
    };
    mq.addEventListener('change', onChange);
    return () => {
      mq.removeEventListener('change', onChange);
    };
  }, [query]);
  return on;
}

/** Тема, которая сейчас на экране: «Системная» — светлая или тёмная. */
export function useResolvedTheme(theme: Theme): 'light' | 'dark' {
  const dark = useMedia('(prefers-color-scheme: dark)');
  return theme === 'system' ? (dark ? 'dark' : 'light') : theme;
}

/** Текущее время, обновляется раз в `everyMs`. */
export function useNow(everyMs: number, active = true): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    const id = setInterval(() => {
      setNow(Date.now());
    }, everyMs);
    return () => {
      clearInterval(id);
    };
  }, [everyMs, active]);
  return now;
}

/** Ширина окна: телефонный вид, когда окно уже 640px. */
export function useNarrow(): boolean {
  return useMedia('(max-width: 639px)');
}

/** Строка сервера для показа: название на языке интерфейса, протокол, задержка. */
export function useServerView() {
  const { locale } = useI18n();
  return useCallback(
    (server: Server, latency: Latency | undefined, best = false, markers = true): ServerView =>
    best
      ? { kind: 'best', name: config.bestLocation[locale], country: null, protocol: null, markers: [], latency }
      : {
          kind: 'server',
          name: serverName(server, locale),
          country: server.country,
          // У балансера — протокол сервера, который сейчас работает.
          protocol: protocolName((latency?.state === 'ok' ? latency.protocol : null) ?? server.protocol),
          markers: markers ? server.markers : [],
          latency,
        },
    [locale],
  );
}

/** Выбранный сервер; null в selectedId — «Лучшая локация». */
export function selectedServer(snap: Snapshot): { server: Server; best: boolean } | null {
  if (snap.selectedId) {
    for (const section of snap.list.sections) {
      const found = section.servers.find((s) => s.id === snap.selectedId);
      if (found) return { server: found, best: false };
    }
  }
  return snap.list.best ? { server: snap.list.best, best: true } : null;
}
