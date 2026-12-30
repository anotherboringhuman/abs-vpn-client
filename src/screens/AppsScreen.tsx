// «Приложения»: какие приложения идут через VPN. Макета нет: собрано из экрана
// «Серверы» (поиск, список). На ПК есть ещё кнопка «Добавить приложение».
//
// Выбор уходит в VPN один раз, когда человек закрыл экран или свернул приложение, а на ПК — ещё
// и когда открыл другое окно: иначе VPN переподключался бы после каждого касания.
import { useCallback, useEffect, useMemo, useRef, useState, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { Notice } from '../components/Controls';
import { ListGroup, SkeletonRow } from '../components/Lists';
import { PickRow } from '../components/PickRow';
import { PlaceSheet } from '../components/PlaceSheet';
import { useI18n } from '../i18n';
import { openAndroidVpnSettings } from '../platform';
import { appNote, markedApps, matchesApp, sortApps, workingApps } from '../state/apps';
import { chosen, pastVpn, setPlace, splitOf, splitText, toggle } from '../state/choice';
import { useDraft, useIgnored } from '../state/draft';
import { useIdlePlaces, useLayout, usePlaceView } from '../state/hooks';
import { useOverlay, useRouter } from '../state/router';
import { useClient, useSnapshot } from '../vpn/context';
import type { Apps, ChoiceMode, InstalledApp } from '../vpn/types';
import { ModeGroup, PickScreen } from './PickScreen';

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

export function AppsScreen(): ReactElement {
  const snap = useSnapshot();
  const client = useClient();
  const i18n = useI18n();
  const { t, locale } = i18n;
  const { back } = useRouter();
  const android = useLayout().platform === 'android';
  const [placing, open, close] = useOverlay<InstalledApp>();
  const [query, setQuery] = useState('');
  const [installed, retry, addInstalled] = useInstalled(!android);
  const picking = useRef(false);
  const [refused, setRefused] = useState(false);
  const { connection, settings } = snap;
  const ready = Array.isArray(installed);
  // Если всё выбранное удалено, делить и правда нечего.
  const ignored = useIgnored(!android && connection.state === 'on' && !connection.apps && ready && workingApps(settings.apps, installed).count > 0);

  const save = useCallback(
    (apps: Apps) => {
      client.updateSettings({ apps });
    },
    [client],
  );
  // Окно «Открыть» — ещё не уход: человек сейчас добавит приложение.
  const applyOnBlur = useCallback(() => !android && !picking.current, [android]);
  const [draft, change] = useDraft(settings.apps, save, applyOnBlur);
  const { mode } = draft;
  const placeView = usePlaceView(draft, settings.sites);
  const present = ready ? installed.filter((app) => !app.missing).map((app) => app.id) : [];
  const idle = useIdlePlaces('apps', present.filter((id) => chosen(settings.apps).includes(id)));

  // Порядок строк — каким был при открытии экрана или смене режима: строка не уезжает из-под
  // пальца, когда её отметили.
  const [first, setFirst] = useState(() => chosen(draft));
  const rows = useMemo(() => (Array.isArray(installed) ? sortApps(installed, first, locale) : []), [installed, first, locale]);
  const icons = useIcons(rows);
  const shown = useMemo(() => rows.filter((app) => matchesApp(app, query)), [rows, query]);

  const marked = useMemo(() => (Array.isArray(installed) ? markedApps(draft, installed) : new Set(chosen(draft))), [draft, installed]);
  const working = useMemo(() => (Array.isArray(installed) ? workingApps(draft, installed) : splitOf(draft)), [draft, installed]);
  const onToggle = useCallback(
    (id: string) => {
      change((apps) => toggle(apps, id));
    },
    [change],
  );
  const onPlace = useCallback(
    (id: string) => {
      const app = rows.find((one) => one.id === id);
      if (app) open(app);
    },
    [open, rows],
  );
  const setMode = (next: ChoiceMode) => {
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
    change((apps) => (chosen(apps).includes(id) ? apps : toggle(apps, id)));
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

  const on = connection.state !== 'off';
  const addButton = (
    <Button variant="secondary" size="sm" onClick={() => void add()}>
      {t('apps.add.action')}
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
  const about = mode === 'only' && ready && working.count === 0 ? t('apps.mode.empty') : android ? t('apps.mode.rules') : '';
  return (
    <PickScreen title={t('apps.title')} search={t('apps.search')} query={query} onQuery={setQuery} action={android ? null : addButton}>
      {refused ? <Notice title={t('apps.add.refusedTitle')}>{t('apps.add.refusedText')}</Notice> : null}
      {ignored && !refused ? (
        <Notice tone="danger" title={t('apps.ignored.title')}>
          {t('apps.ignored.text')}
        </Notice>
      ) : idle && !refused ? (
        <Notice tone="danger" title={t('place.idle.title')}>
          {t('place.idle.text')}
        </Notice>
      ) : null}
      {query ? null : (
        <>
          {snap.lockdown && pastVpn(working) ? (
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
          <ModeGroup
            title={t('apps.mode.title')}
            footer={about ? `${when} ${about}` : when}
            mode={mode}
            onChange={setMode}
            except={t('apps.mode.exceptText')}
            only={t('apps.mode.onlyText')}
          />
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
        <ListGroup title={<span role="status">{splitText('apps', working, i18n)}</span>} footer={android ? undefined : t('apps.add.hint')}>
          {shown.map((app) => {
            const place = placeView(app.id);
            return (
              <PickRow
                key={app.id}
                id={app.id}
                name={app.name}
                note={place.note && marked.has(app.id) ? place.note : appNote(app, i18n)}
                icon={icons[app.id]}
                checked={marked.has(app.id)}
                place={place.name}
                country={place.country}
                onToggle={onToggle}
                onPlace={onPlace}
              />
            );
          })}
        </ListGroup>
      ) : (
        <div className="servers__empty">
          <p className="headline">{t('apps.notFound')}</p>
          {android ? null : <p className="body">{t('apps.add.hint')}</p>}
        </div>
      )}
      {placing ? (
        <PlaceSheet
          name={placing.name}
          text={t('apps.place')}
          id={placing.id}
          choice={draft}
          other={settings.sites}
          onChoose={(place) => {
            change((apps) => setPlace(apps, placing.id, place));
          }}
          onClose={close}
        />
      ) : null}
    </PickScreen>
  );
}
