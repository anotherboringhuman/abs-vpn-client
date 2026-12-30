// Общие хуки экранов: вид (телефон или ПК), текущее время для таймеров, названия серверов.
import { createContext, useCallback, useContext, useEffect, useMemo, useState } from 'react';
import { config } from '../config';
import { useI18n } from '../i18n';
import type { Platform } from '../platform';
import type { ServerView } from '../components/ServerRow';
import { useSnapshot } from '../vpn/context';
import type { Choice, Latency, Server, Snapshot, Theme } from '../vpn/types';
import { livePlaces, MAX_PLACES, placedNow } from './choice';
import { useIgnored } from './draft';
import { matchesQuery, protocolName, serverName } from './format';
import { pingsOf, serverGroups, showsBest, type Pings } from './servers';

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

/**
 * Задержка для сортировки. Повторная проверка порядок не меняет, пока не закончится: иначе строки
 * прыгали бы под курсором. Первая — ставит ответившие серверы наверх сразу.
 */
function usePings(latency: Snapshot['latency']): Pings {
  const now = useMemo(() => pingsOf(latency), [latency]);
  const checking = useMemo(() => Object.values(latency).some((l) => l.state === 'checking'), [latency]);
  const [settled, setSettled] = useState<Pings>(now);
  if (!checking && settled !== now) setSettled(now);
  return useMemo(() => (checking ? { ...now, ...settled } : now), [checking, now, settled]);
}

/** Строка списка серверов; `id: null` — «Лучшая локация». */
export interface ServerListRow {
  id: string | null;
  view: ServerView;
}

export interface ServerListGroup {
  key: string;
  title: string;
  rows: ServerListRow[];
}

/** Список серверов как на экране «Серверы»: поиск, скрытые категории, порядок по задержке. */
export function useServerGroups(query: string): ServerListGroup[] {
  const { list, latency, settings } = useSnapshot();
  const { t, locale } = useI18n();
  const view = useServerView();
  const { hiddenServers, sortByPing } = settings;
  const allPings = usePings(latency);
  const pings = sortByPing ? allPings : null;
  return useMemo(() => {
    const out: ServerListGroup[] = [];
    const { best } = list;
    const bestName = config.bestLocation;
    const q = query.trim().toLowerCase();
    if (best && showsBest(list, hiddenServers) && (!q || bestName.ru.toLowerCase().includes(q) || bestName.en.toLowerCase().includes(q))) {
      out.push({ key: 'auto', title: t('servers.auto'), rows: [{ id: null, view: view(best, latency[best.id], true) }] });
    }
    for (const { key, title, servers } of serverGroups(list, hiddenServers, locale, pings)) {
      const rows = servers.filter((s) => matchesQuery(s, query)).map((s) => ({ id: s.id, view: view(s, latency[s.id]) }));
      // Пустая секция при поиске скрывается.
      if (rows.length) out.push({ key, title, rows });
    }
    return out;
  }, [list, latency, query, locale, t, view, hiddenServers, pings]);
}

export interface PlaceView {
  /** «Без VPN», «Через VPN» или название локации. */
  name: string;
  country: string | null;
  /** Почему идёт через главный сервер, хотя выбрана локация. */
  note: string | undefined;
}

/** Локации, которые есть в подписке. */
export function useKnownPlaces(): Set<string> {
  const { list } = useSnapshot();
  return useMemo(() => {
    const ids = list.sections.flatMap((s) => s.servers.map((server) => server.id));
    return new Set(list.best ? [list.best.id, ...ids] : ids);
  }, [list]);
}

/** Что будет с отмеченным приложением или сайтом. `other` — выбор соседнего экрана: локации у них общие. */
export function usePlaceView(choice: Choice, other: Choice): (id: string) => PlaceView {
  const { list } = useSnapshot();
  const known = useKnownPlaces();
  const { t } = useI18n();
  const view = useServerView();
  return useMemo(() => {
    const servers = new Map(list.sections.flatMap((s) => s.servers).map((s) => [s.id, s]));
    const live = livePlaces(known, choice, other);
    return (id) => {
      const place = choice.places[id];
      const main = { name: t('apps.mark.only'), country: null, note: undefined };
      if (place === undefined) return choice.mode === 'only' ? main : { ...main, name: t('apps.mark.except') };
      const best = list.best?.id === place;
      const server = best ? list.best : servers.get(place);
      if (!server) return { ...main, note: list.status === 'ready' ? t('place.lost') : undefined };
      if (!live.has(place)) return { ...main, note: t('place.over', { n: MAX_PLACES }) };
      const { name, country } = view(server, undefined, best);
      return { name, country, note: undefined };
    };
  }, [list, t, view, known, choice, other]);
}

/**
 * Свои локации выбраны, а туннель работает без них: ядро их не приняло или одна из них вернулась
 * в подписку уже после подключения. `ids` — выбранное, которое есть на этом устройстве.
 */
export function useIdlePlaces(what: 'apps' | 'sites', ids: readonly string[]): boolean {
  const { connection, settings } = useSnapshot();
  const known = useKnownPlaces();
  const live = livePlaces(known, settings.apps, settings.sites);
  return useIgnored(connection.state === 'on' && placedNow(settings[what], live, ids) > (connection[what]?.placed ?? 0));
}
