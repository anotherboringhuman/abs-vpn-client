// Серверы: обновление подписки, поиск, легенда, «Лучшая локация», секции.
// design/static/phone-servers.html и desktop-servers.html; секции — docs/subscription.md.
import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { Notice, TextField } from '../components/Controls';
import { Icon } from '../components/Icon';
import { ListGroup, SkeletonRow } from '../components/Lists';
import { LegendIcon } from '../components/MarkerIcon';
import { ServerRow, type ServerView } from '../components/ServerRow';
import { config } from '../config';
import { useI18n } from '../i18n';
import { formatAgo, matchesQuery } from '../state/format';
import { selectedServer, useLayout, useNow, useServerView } from '../state/hooks';
import { useRouter } from '../state/router';
import { useClient, useSnapshot } from '../vpn/context';
import type { Section } from '../vpn/types';

interface Row {
  id: string | null;
  view: ServerView;
}

interface Group {
  key: string;
  title: string;
  rows: Row[];
}

function sectionTitle(section: Section, locale: 'ru' | 'en'): string {
  if (section.known) {
    const known = config.sections.find((s) => s.id === section.known);
    if (known) return known[locale];
  }
  return section.title || config.defaultSection[locale];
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

export function ServersScreen(): ReactElement {
  const snap = useSnapshot();
  const client = useClient();
  const layout = useLayout();
  const { go } = useRouter();
  const i18n = useI18n();
  const { t, locale } = i18n;
  const view = useServerView();
  const now = useNow(30_000);
  const [query, setQuery] = useState('');
  const listRef = useRef<HTMLDivElement>(null);

  const groups = useMemo<Group[]>(() => {
    const out: Group[] = [];
    const best = snap.list.best;
    const bestName = config.bestLocation;
    const q = query.trim().toLowerCase();
    if (best && (!q || bestName.ru.toLowerCase().includes(q) || bestName.en.toLowerCase().includes(q))) {
      out.push({ key: 'auto', title: t('servers.auto'), rows: [{ id: null, view: view(best, snap.latency[best.id], true) }] });
    }
    for (const section of snap.list.sections) {
      const rows = section.servers.filter((s) => matchesQuery(s, query)).map((s) => ({ id: s.id, view: view(s, snap.latency[s.id]) }));
      // Пустая секция при поиске скрывается.
      if (rows.length) out.push({ key: section.id, title: sectionTitle(section, locale), rows });
    }
    return out;
  }, [snap.list, snap.latency, query, locale, t, view]);

  const markers = useMemo(() => {
    const found = new Set<string>();
    for (const section of snap.list.sections) for (const s of section.servers) for (const m of s.markers) found.add(m);
    return config.markers.filter((m) => found.has(m.id) && (m.id === 'gemini' || m.id === 'torrent'));
  }, [snap.list.sections]);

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
  useEffect(() => {
    if (ready) check(false);
  }, [ready, snap.list.best, snap.list.sections, check]);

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
          <h1 className="title-1">{t('servers.title')}</h1>
          {snap.subscription ? (
            <span className="caption muted">{t('servers.updated', { ago: formatAgo(snap.subscription.updatedAt, now, i18n) })}</span>
          ) : null}
        </div>
        <button type="button" className="refresh" aria-label={t('servers.refresh')} title={t('servers.refresh')} aria-busy={refreshing} onClick={() => { client.refresh(); check(true); }}>
          <Icon name="refresh" size={20} className={refreshing ? 'is-spin' : undefined} />
        </button>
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
  } else {
    body = (
      <>
        {selectedDown ? <Notice title={t('servers.down.title')}>{t('servers.down.text')}</Notice> : null}
        {markers.length && !query ? (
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
        ) : null}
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
      </>
    );
  }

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
