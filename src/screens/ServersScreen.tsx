// Серверы: обновление подписки, поиск, легенда, «Лучшая локация», секции. Свой экран, а на компьютере
// по желанию — часть главной. design/static/phone-servers.html и desktop-servers.html; секции —
// docs/subscription.md; что скрыто и в каком порядке — src/state/servers.ts.
import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { Notice, TextField } from '../components/Controls';
import { ListGroup, SkeletonRow } from '../components/Lists';
import { LegendIcon } from '../components/MarkerIcon';
import { RefreshButton } from '../components/RefreshButton';
import { ServerRow, type ServerView } from '../components/ServerRow';
import { config } from '../config';
import { useI18n } from '../i18n';
import { formatAgo, matchesQuery } from '../state/format';
import { selectedServer, useLayout, useNow, useServerView } from '../state/hooks';
import { useRouter } from '../state/router';
import { pingsOf, serverGroups, showsBest, type Pings } from '../state/servers';
import { useClient, useSnapshot } from '../vpn/context';
import type { Snapshot } from '../vpn/types';

interface Row {
  id: string | null;
  view: ServerView;
}

interface Group {
  key: string;
  title: string;
  rows: Row[];
}

/** Столько цифры на главной считаются свежими: список там виден всегда, и сам он не обновляется. */
const STALE = 10 * 60_000;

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

/** id строк, которые сейчас видны: их задержку проверяем первой. */
function rowsOnScreen(list: HTMLElement | null, bestId: string | undefined): string[] {
  const out: string[] = [];
  for (const row of list?.querySelectorAll<HTMLElement>('[data-server]') ?? []) {
    const { top, bottom } = row.getBoundingClientRect();
    if (bottom <= 0 || top >= window.innerHeight) continue;
    const id = row.dataset.server === 'best' ? bestId : row.dataset.server;
    if (id) out.push(id);
  }
  return out;
}

/** Список целиком: шапка с поиском и всё под ней. `inHome` — стоит на главной рядом с кнопкой. */
function useServerPanel(inHome: boolean): { header: ReactElement; body: ReactElement } {
  const snap = useSnapshot();
  const client = useClient();
  const { go } = useRouter();
  const i18n = useI18n();
  const { t, locale } = i18n;
  const view = useServerView();
  const now = useNow(30_000);
  const [query, setQuery] = useState('');
  const listRef = useRef<HTMLDivElement>(null);

  const { hiddenServers, sortByPing } = snap.settings;
  const allPings = usePings(snap.latency);
  const pings = sortByPing ? allPings : null;
  const groups = useMemo<Group[]>(() => {
    const out: Group[] = [];
    const best = snap.list.best;
    const bestName = config.bestLocation;
    const q = query.trim().toLowerCase();
    if (best && showsBest(snap.list, hiddenServers) && (!q || bestName.ru.toLowerCase().includes(q) || bestName.en.toLowerCase().includes(q))) {
      out.push({ key: 'auto', title: t('servers.auto'), rows: [{ id: null, view: view(best, snap.latency[best.id], true) }] });
    }
    for (const { key, title, servers } of serverGroups(snap.list, hiddenServers, locale, pings)) {
      const rows = servers.filter((s) => matchesQuery(s, query)).map((s) => ({ id: s.id, view: view(s, snap.latency[s.id]) }));
      // Пустая секция при поиске скрывается.
      if (rows.length) out.push({ key, title, rows });
    }
    return out;
  }, [snap.list, snap.latency, query, locale, t, view, hiddenServers, pings]);

  const markers = useMemo(() => {
    const found = new Set(groups.flatMap((g) => g.rows.flatMap((r) => r.view.markers)));
    return config.markers.filter((m) => found.has(m.id) && (m.id === 'gemini' || m.id === 'torrent'));
  }, [groups]);

  const visibleIds = groups.flatMap((g) => g.rows.map((r) => r.id));
  const focusId = visibleIds.includes(snap.selectedId) ? snap.selectedId : visibleIds[0];
  const selected = selectedServer(snap);
  const selectedDown = selected ? snap.latency[selected.server.id]?.state === 'down' : false;

  const choose = useCallback(
    (id: string | null) => {
      client.select(id);
      go('home');
    },
    [client, go],
  );

  // Стрелки двигают фокус по всему списку, Tab попадает только на выбранную строку.
  const onRowKey = useCallback((e: KeyboardEvent<HTMLButtonElement>) => {
    const rows = Array.from(listRef.current?.querySelectorAll<HTMLButtonElement>('[role="radio"]') ?? []);
    const i = rows.indexOf(e.currentTarget);
    const next =
      e.key === 'ArrowDown' ? rows[i + 1] : e.key === 'ArrowUp' ? rows[i - 1] : e.key === 'Home' ? rows[0] : e.key === 'End' ? rows[rows.length - 1] : undefined;
    if (!next) return;
    e.preventDefault();
    next.focus();
  }, []);

  // Проверка задержки: при открытии списка, после обновления подписки и по кнопке.
  const bestId = snap.list.best?.id;
  const check = useCallback(
    (force: boolean) => {
      client.checkLatency(rowsOnScreen(listRef.current, bestId), force);
    },
    [client, bestId],
  );
  const ready = snap.list.status === 'ready';
  // На главной список есть и тогда, когда окна не видно: приложение запустилось с Windows и сидит
  // в трее. Проверяем, когда окно откроют, а потом — если цифры устарели.
  const [seen, setSeen] = useState(() => !inHome || document.hasFocus());
  const checkedAt = useRef(0);
  useEffect(() => {
    if (!ready || !seen) return;
    checkedAt.current = Date.now();
    check(false);
  }, [ready, seen, snap.list.best, snap.list.sections, check]);
  useEffect(() => {
    if (!inHome) return;
    const onSeen = () => {
      setSeen(true);
      if (!checkedAt.current || Date.now() - checkedAt.current < STALE) return;
      checkedAt.current = Date.now();
      check(false);
    };
    window.addEventListener('focus', onSeen);
    window.addEventListener('pointermove', onSeen, { passive: true });
    return () => {
      window.removeEventListener('focus', onSeen);
      window.removeEventListener('pointermove', onSeen);
    };
  }, [inHome, check]);

  // Прокрутили во время проверки — вперёд выходят строки, которые видны теперь.
  const checking = Object.values(snap.latency).some((l) => l.state === 'checking');
  useEffect(() => {
    if (!checking) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const onScroll = () => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        check(false);
      }, 200);
    };
    // Прокручивается не окно, а блок внутри: событие ловим на погружении.
    window.addEventListener('scroll', onScroll, { capture: true, passive: true });
    return () => {
      clearTimeout(timer);
      window.removeEventListener('scroll', onScroll, { capture: true });
    };
  }, [checking, check]);

  const refreshing = snap.list.refreshing;
  const header = (
    <>
      <div className="titlebar">
        <div className="titlebar__text">
          {inHome ? <h2 className="title-2">{t('servers.title')}</h2> : <h1 className="title-1">{t('servers.title')}</h1>}
          {snap.subscription ? (
            <span className="caption muted">{t('servers.updated', { ago: formatAgo(snap.subscription.updatedAt, now, i18n) })}</span>
          ) : null}
        </div>
        <RefreshButton onClick={() => { check(true); }} />
      </div>
      <TextField
        aria-label={t('servers.search')}
        placeholder={t('servers.search')}
        value={query}
        enterKeyHint="search"
        autoComplete="off"
        spellCheck={false}
        onChange={(e) => {
          setQuery(e.target.value);
        }}
      />
    </>
  );

  let body: ReactElement;
  if (snap.list.status === 'loading') {
    body = (
      <ListGroup title={config.defaultSection[locale]}>
        <span className="sr-only" role="status">
          {t('servers.loading')}
        </span>
        <SkeletonRow />
        <SkeletonRow />
        <SkeletonRow />
      </ListGroup>
    );
  } else if (!snap.list.best && snap.list.sections.length === 0) {
    body = (
      <div className="servers__empty">
        <p className="headline">{t('servers.empty.title')}</p>
        <Button variant="secondary" size="sm" loading={refreshing} onClick={() => { client.refresh(); }}>
          {t('servers.empty.action')}
        </Button>
      </div>
    );
  } else if (groups.length === 0 && !query.trim()) {
    // Скрыли всё, что было.
    body = (
      <div className="servers__empty">
        <p className="headline">{t('servers.hidden.title')}</p>
        <Button variant="secondary" size="sm" onClick={() => { go('appearance'); }}>
          {t('servers.hidden.action')}
        </Button>
      </div>
    );
  } else {
    const legend =
      markers.length && !query ? (
        <section className="abs-legend" aria-labelledby="legend-title">
          <h2 id="legend-title" className="body-strong">
            {t('servers.legend')}
          </h2>
          {markers.map((m) => (
            <div key={m.id} className="abs-legend__row">
              <LegendIcon id={m.id === 'gemini' ? 'gemini' : 'torrent'} />
              <span className="body">{m[locale]}</span>
            </div>
          ))}
        </section>
      ) : null;
    body = (
      <>
        {/* На главной хватит слова «Недоступен» в строке: место для сообщений — под кнопкой, и оно одно. */}
        {selectedDown && !inHome ? <Notice title={t('servers.down.title')}>{t('servers.down.text')}</Notice> : null}
        {inHome ? null : legend}
        <div ref={listRef} className="servers__list">
          {groups.map((g) => (
            <ListGroup key={g.key} title={g.title} role="radiogroup" label={g.key === 'auto' ? t('servers.autoLabel') : g.title}>
              {g.rows.map((r) => (
                <ServerRow
                  key={r.id ?? 'best'}
                  id={r.id}
                  view={r.view}
                  selected={r.id === snap.selectedId}
                  tabIndex={r.id === focusId ? 0 : -1}
                  onChoose={choose}
                  onKeyDown={onRowKey}
                />
              ))}
            </ListGroup>
          ))}
          {groups.length === 0 ? <p className="body servers__nothing">{t('servers.notFound')}</p> : null}
        </div>
        {/* На главной список перед глазами всегда: пояснение не должно каждый раз занимать его начало. */}
        {inHome ? legend : null}
      </>
    );
  }

  return { header, body };
}

/** Список на главной: шапка стоит на месте, прокручиваются только серверы. */
export function HomeServers(): ReactElement {
  const { t } = useI18n();
  const { header, body } = useServerPanel(true);
  return (
    <section className="desk__servers" aria-label={t('servers.title')}>
      <div className="servers__head">{header}</div>
      <div className="desk__servers-list">{body}</div>
    </section>
  );
}

export function ServersScreen(): ReactElement {
  const layout = useLayout();
  const { header, body } = useServerPanel(false);
  if (layout.kind === 'desktop') {
    return (
      <div className="desk__column">
        <div className="servers__head">{header}</div>
        {body}
      </div>
    );
  }
  return (
    <>
      <header className="phone__header">{header}</header>
      <main className="phone__scroll">{body}</main>
    </>
  );
}
