// «Приложения»: какие приложения идут через VPN. Макета нет: собрано из экрана
// «Серверы» (поиск, список). На Android — вложенный экран настроек со стрелкой «Назад», на ПК —
// своя вкладка и кнопка «Добавить приложение».
//
// Выбор уходит в VPN один раз, когда человек закрыл экран или свернул приложение, а на ПК — ещё
// и когда открыл другое окно: иначе VPN переподключался бы после каждого касания.
import { useCallback, useEffect, useMemo, useRef, useState, type ReactElement } from 'react';
import { AppRow } from '../components/AppRow';
import { Button } from '../components/Button';
import { ChoiceList, Notice, TextField } from '../components/Controls';
import { ListGroup, SkeletonRow } from '../components/Lists';
import { useI18n } from '../i18n';
import { openAndroidVpnSettings } from '../platform';
import { appNote, appsText, chosenApps, markedApps, matchesApp, sortApps, toggleApp, workingApps } from '../state/apps';
import { useLayout } from '../state/hooks';
import { useRouter } from '../state/router';
import { useClient, useSnapshot } from '../vpn/context';
import type { Apps, AppsMode, InstalledApp, Snapshot } from '../vpn/types';

/** Значков за один запрос: первые строки получают их сразу, не дожидаясь остальных. */
const ICONS_AT_ONCE = 16;

type Loaded = InstalledApp[] | 'loading' | 'failed';

/**
 * Приложения телефона или компьютера, кнопка «Повторить» и добавление своего.
 *
 * `live` — читать список заново, когда человек вернулся в окно: он мог запустить игру, которой
 * в списке не было.
 */
function useInstalled(live: boolean): [Loaded, () => void, (app: InstalledApp) => void] {
  const client = useClient();
  const [installed, setInstalled] = useState<Loaded>('loading');
  // Отдельно: список ещё читается или не прочитался — добавленное не теряем и список им не подменяем.
  const [added, setAdded] = useState<InstalledApp[]>([]);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let alive = true;
    void client.installedApps().then((apps) => {
      // Пустой список — не прочитался: хотя бы магазин и настройки на телефоне есть.
      if (alive) setInstalled(apps?.length ? apps : 'failed');
    });
    return () => {
      alive = false;
    };
  }, [client, attempt]);
  useEffect(() => {
    if (!live) return;
    let alive = true;
    const onFocus = () => {
      void client.installedApps().then((apps) => {
        // Не прочитался — остаётся прежний.
        if (alive && apps?.length) setInstalled(apps);
      });
    };
    window.addEventListener('focus', onFocus);
    return () => {
      alive = false;
      window.removeEventListener('focus', onFocus);
    };
  }, [client, live]);
  const retry = useCallback(() => {
    setInstalled('loading');
    setAttempt((n) => n + 1);
  }, []);
  const add = useCallback((app: InstalledApp) => {
    setAdded((all) => [...all.filter((one) => one.id !== app.id), app]);
  }, []);
  const all = useMemo(
    () => (Array.isArray(installed) ? [...installed, ...added.filter((app) => !installed.some((one) => one.id === app.id))] : installed),
    [installed, added],
  );
  return [all, retry, add];
}

/** Значки по порядку строк, частями. Прочитанные второй раз не просим: порядок меняется с режимом. */
function useIcons(rows: InstalledApp[]): Record<string, string> {
  const client = useClient();
  const [icons, setIcons] = useState<Record<string, string>>({});
  const asked = useRef(new Set<string>());
  useEffect(() => {
    const closed = new AbortController();
    void (async () => {
      const ids = rows.map((app) => app.id).filter((id) => !asked.current.has(id));
      for (let i = 0; i < ids.length; i += ICONS_AT_ONCE) {
        const some = ids.slice(i, i + ICONS_AT_ONCE);
        const part = await client.appIcons(some);
        if (closed.signal.aborted) return;
        some.forEach((id) => asked.current.add(id));
        setIcons((all) => ({ ...all, ...part }));
      }
    })();
    return () => {
      closed.abort();
    };
  }, [client, rows]);
  return icons;
}

/**
 * Выбор на экране. Отдаётся VPN, когда экран закрыли или приложение свернули, — даже прежний:
 * VPN сам сверит его с тем, что у него стоит. Приложение поставили заново или прошлый раз выбор
 * не записался — достаточно зайти на экран. Совпало — VPN ничего не делает.
 *
 * `onBlur` — отдать и тогда, когда человек перешёл в другое окно: на ПК он идёт проверять,
 * как теперь работает приложение, а наше окно остаётся открытым.
 */
function useDraft(saved: Apps, save: (apps: Apps) => void, onBlur: () => boolean): [Apps, (change: (apps: Apps) => Apps) => void] {
  const [draft, setDraft] = useState(saved);
  const latest = useRef({ draft, save, onBlur });
  const sent = useRef(draft);
  useEffect(() => {
    latest.current = { draft, save, onBlur };
  }, [draft, save, onBlur]);
  useEffect(() => {
    const commit = () => {
      sent.current = latest.current.draft;
      latest.current.save(latest.current.draft);
    };
    const onLeave = () => {
      if (sent.current !== latest.current.draft && latest.current.onBlur()) commit();
    };
    const onHide = () => {
      if (document.visibilityState === 'hidden') commit();
    };
    document.addEventListener('visibilitychange', onHide);
    window.addEventListener('blur', onLeave);
    return () => {
      document.removeEventListener('visibilitychange', onHide);
      window.removeEventListener('blur', onLeave);
      commit();
    };
  }, []);
  return [draft, setDraft];
}

/**
 * Выбор есть, VPN включён, а делить приложения он не стал. Сразу после переключения — ещё не повод.
 * Если всё выбранное удалено, делить и правда нечего.
 */
function useIgnored({ connection, settings }: Snapshot, installed: Loaded): boolean {
  const now = connection.state === 'on' && !connection.apps && Array.isArray(installed) && workingApps(settings.apps, installed) > 0;
  const [ignored, setIgnored] = useState(false);
  useEffect(() => {
    const id = setTimeout(() => {
      setIgnored(now);
    }, now ? 3000 : 0);
    return () => {
      clearTimeout(id);
    };
  }, [now]);
  return now && ignored;
}

export function AppsScreen(): ReactElement {
  const snap = useSnapshot();
  const client = useClient();
  const i18n = useI18n();
  const { t, locale } = i18n;
  const { back } = useRouter();
  const layout = useLayout();
  const phone = layout.kind === 'phone';
  const android = layout.platform === 'android';
  const [query, setQuery] = useState('');
  const [installed, retry, addInstalled] = useInstalled(!android);
  const picking = useRef(false);
  const [refused, setRefused] = useState(false);
  const ignored = useIgnored(snap, installed) && !android;
  const ready = Array.isArray(installed);

  const save = useCallback(
    (apps: Apps) => {
      client.updateSettings({ apps });
    },
    [client],
  );
  // Окно «Открыть» — ещё не уход: человек сейчас добавит приложение.
  const applyOnBlur = useCallback(() => !android && !picking.current, [android]);
  const [draft, change] = useDraft(snap.settings.apps, save, applyOnBlur);
  const { mode } = draft;

  // Порядок строк — каким был при открытии экрана или смене режима: строка не уезжает из-под
  // пальца, когда её отметили.
  const [first, setFirst] = useState(() => chosenApps(draft));
  const rows = useMemo(() => (Array.isArray(installed) ? sortApps(installed, first, locale) : []), [installed, first, locale]);
  const icons = useIcons(rows);
  const shown = useMemo(() => rows.filter((app) => matchesApp(app, query)), [rows, query]);

  const marked = useMemo(() => (Array.isArray(installed) ? markedApps(draft, installed) : new Set(chosenApps(draft))), [draft, installed]);
  const working = useMemo(() => (Array.isArray(installed) ? workingApps(draft, installed) : marked.size), [draft, installed, marked]);
  const toggle = useCallback(
    (id: string) => {
      change((apps) => toggleApp(apps, id));
    },
    [change],
  );
  const setMode = (next: AppsMode) => {
    change((apps) => ({ ...apps, mode: next }));
    setFirst(draft[next]);
  };

  const add = async () => {
    if (picking.current) return;
    picking.current = true;
    setRefused(false);
    const picked = await client.pickApp();
    picking.current = false;
    setRefused(picked === 'refused');
    if (typeof picked === 'string') return;
    const { id } = picked.added;
    addInstalled(picked.added);
    change((apps) => (chosenApps(apps).includes(id) ? apps : toggleApp(apps, id)));
    // Добавленное видно сразу: сверху, среди отмеченных.
    setFirst((ids) => [...ids, id]);
    setQuery('');
  };

  useEffect(() => {
    if (!android) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') back();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [back, android]);

  const on = snap.connection.state !== 'off';
  const addButton = (
    <Button variant="secondary" size="sm" onClick={() => void add()}>
      {t('apps.add.action')}
    </Button>
  );
  const header = (
    <>
      {android ? (
        <h1 className="title-1">{t('apps.title')}</h1>
      ) : (
        <div className="titlebar">
          <h1 className="title-1">{t('apps.title')}</h1>
          {addButton}
        </div>
      )}
      <TextField
        aria-label={t('apps.search')}
        placeholder={t('apps.search')}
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
  const backButton = (
    <Button variant="ghost" size="sm" icon="chevron-left" className="key__back" onClick={back}>
      {t('key.back')}
    </Button>
  );

  const openBlock = () => {
    // При включённом VPN Android сам скажет, что запрет сняли; при выключенном — забываем о нём.
    if (on) openAndroidVpnSettings();
    else client.releaseBlock();
  };

  const when = android
    ? t(on ? 'apps.mode.applyOn' : 'apps.mode.apply')
    : t(on ? 'apps.mode.applyOnDesktop' : 'apps.mode.applyDesktop');
  // На ПК — только когда применится: так короче. Пустой выбор объясняем везде.
  const about = mode === 'only' && ready && working === 0 ? t('apps.mode.empty') : android ? t('apps.mode.rules') : '';
  const body = (
    <>
      {refused ? <Notice title={t('apps.add.refusedTitle')}>{t('apps.add.refusedText')}</Notice> : null}
      {ignored && !refused ? (
        <Notice tone="danger" title={t('apps.ignored.title')}>
          {t('apps.ignored.text')}
        </Notice>
      ) : null}
      {query ? null : (
        <>
          {snap.lockdown && marked.size > 0 ? (
            <Notice
              tone="danger"
              title={t('apps.lockdown.title')}
              action={
                <Button variant="secondary" size="sm" onClick={openBlock}>
                  {t('home.action.settings')}
                </Button>
              }
            >
              {t('apps.lockdown.text')}
            </Notice>
          ) : null}
          <ListGroup title={t('apps.mode.title')} footer={about ? `${when} ${about}` : when}>
            <ChoiceList
              label={t('apps.mode.title')}
              value={mode}
              onChange={setMode}
              options={[
                { value: 'except', label: t('apps.mode.except'), text: t('apps.mode.exceptText') },
                { value: 'only', label: t('apps.mode.only'), text: t('apps.mode.onlyText') },
              ]}
            />
          </ListGroup>
        </>
      )}
      {installed === 'failed' ? (
        <div className="servers__empty">
          <p className="headline">{t('apps.failed.title')}</p>
          <Button variant="secondary" size="sm" onClick={retry}>
            {t('apps.failed.action')}
          </Button>
        </div>
      ) : installed === 'loading' ? (
        <ListGroup title={t('apps.title')}>
          <span className="sr-only" role="status">
            {t('apps.loading')}
          </span>
          <SkeletonRow />
          <SkeletonRow />
          <SkeletonRow />
        </ListGroup>
      ) : shown.length ? (
        <ListGroup title={<span role="status">{appsText({ mode, count: working }, i18n)}</span>} footer={android ? undefined : t('apps.add.hint')}>
          {shown.map((app) => (
            <AppRow key={app.id} id={app.id} name={app.name} note={appNote(app, i18n)} icon={icons[app.id]} checked={marked.has(app.id)} mark={t(mode === 'except' ? 'apps.mark.except' : 'apps.mark.only')} onToggle={toggle} />
          ))}
        </ListGroup>
      ) : (
        <div className="servers__empty">
          <p className="headline">{t('apps.notFound')}</p>
          {android ? null : <p className="body">{t('apps.add.hint')}</p>}
        </div>
      )}
    </>
  );

  if (!android) {
    return phone ? (
      <>
        <header className="phone__header">{header}</header>
        <main className="phone__scroll">{body}</main>
      </>
    ) : (
      <div className="desk__column">
        <div className="servers__head">{header}</div>
        {body}
      </div>
    );
  }
  if (phone) {
    return (
      <div className="phone">
        <header className="phone__header apps__header">
          {backButton}
          {header}
        </header>
        <main className="phone__scroll apps__scroll">{body}</main>
      </div>
    );
  }
  return (
    <div className="key">
      <header className="key__header">{backButton}</header>
      <main className="key__main">
        <div className="key__column">
          <div className="servers__head">{header}</div>
          {body}
        </div>
      </main>
    </div>
  );
}
