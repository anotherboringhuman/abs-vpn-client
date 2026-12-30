// «Сайты»: какие сайты идут через VPN. Макета нет: собрано так же, как «Приложения»,
// только список готовый — популярные сервисы по группам, а свой сайт человек добавляет сам.
import { useCallback, useEffect, useMemo, useRef, useState, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { Notice, TextField } from '../components/Controls';
import { ListGroup } from '../components/Lists';
import { PickRow } from '../components/PickRow';
import { PlaceSheet } from '../components/PlaceSheet';
import { Sheet } from '../components/Sheet';
import { useI18n } from '../i18n';
import { chosen, setPlace, toggle } from '../state/choice';
import { useDraft, useIgnored } from '../state/draft';
import { useIdlePlaces, useLayout, usePlaceView } from '../state/hooks';
import { useOverlay, useRouter } from '../state/router';
import { apartNames, isKnownSite, isOwnSite, matchesSite, serviceGroups, serviceIcon, siteName } from '../state/services';
import { useClient, useSnapshot } from '../vpn/context';
import type { ChoiceMode, Sites } from '../vpn/types';
import { ModeGroup, PickScreen } from './PickScreen';

type Over = { place: string } | { add: string };

/** «Добавить сайт»: адрес можно вписать или вставить ссылкой. */
function AddSite({ start, onAdd, onClose }: { start: string; onAdd: (domain: string) => void; onClose: () => void }): ReactElement {
  const { t } = useI18n();
  const client = useClient();
  const [text, setText] = useState(start);
  const [wrong, setWrong] = useState(false);
  // Не autoFocus: он срабатывает раньше, чем окно открылось, и оно уводит фокус на крестик.
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => {
    field.current?.focus();
  }, []);
  const submit = async () => {
    const domain = await client.siteDomain(text);
    if (domain) onAdd(domain);
    else setWrong(true);
  };
  return (
    <Sheet title={t('sites.add.title')} onClose={onClose}>
      <form
        className="abs-sheet__form"
        noValidate
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <TextField
          ref={field}
          label={t('sites.add.label')}
          hint={t('sites.add.hint')}
          error={wrong ? t('sites.add.error') : undefined}
          placeholder="example.com"
          value={text}
          inputMode="url"
          autoCapitalize="none"
          autoComplete="off"
          autoCorrect="off"
          spellCheck={false}
          enterKeyHint="done"
          onChange={(e) => {
            setText(e.target.value);
            setWrong(false);
          }}
        />
        <Button type="submit" disabled={!text.trim()}>
          {t('sites.add.submit')}
        </Button>
      </form>
    </Sheet>
  );
}

export function SitesScreen(): ReactElement {
  const { settings, connection } = useSnapshot();
  const client = useClient();
  const i18n = useI18n();
  const { t, locale } = i18n;
  const { back } = useRouter();
  const android = useLayout().platform === 'android';
  const [query, setQuery] = useState('');
  const [over, open, close] = useOverlay<Over>();

  const save = useCallback(
    (sites: Sites) => {
      client.updateSettings({ sites });
    },
    [client],
  );
  const applyOnBlur = useCallback(() => !android, [android]);
  const [draft, change] = useDraft(settings.sites, save, applyOnBlur);
  const { mode } = draft;
  const placeView = usePlaceView(draft, settings.apps);
  const ignored = useIgnored(connection.state === 'on' && !connection.sites && chosen(settings.sites).some(isKnownSite));
  const idle = useIdlePlaces('sites', chosen(settings.sites).filter(isKnownSite));

  // Отмеченные — сверху, какими были при открытии экрана или смене режима: строка не уезжает из-под
  // пальца, когда её отметили. Свои сайты видны, пока открыт экран, даже если отметку сняли.
  const [first, setFirst] = useState(() => chosen(draft).filter(isKnownSite));
  const [own, setOwn] = useState(() => [...new Set([...draft.except, ...draft.only])].filter(isOwnSite));
  const marked = useMemo(() => new Set(chosen(draft)), [draft]);

  const groups = useMemo(() => {
    const names = new Intl.Collator(locale, { sensitivity: 'base', numeric: true });
    const top = [...first].sort((a, b) => names.compare(siteName(a, locale), siteName(b, locale)));
    const rest = (ids: string[]) => ids.filter((id) => !first.includes(id));
    return [
      { id: 'chosen', title: t('sites.chosen'), ids: top },
      { id: 'own', title: t('sites.own'), ids: rest(own) },
      ...serviceGroups.map((g) => ({ id: g.id, title: g[locale], ids: rest(g.services.map((s) => s.id)) })),
    ];
  }, [first, own, locale, t]);
  const shown = useMemo(
    () => groups.map((g) => ({ ...g, ids: g.ids.filter((id) => matchesSite(id, query)) })).filter((g) => g.ids.length),
    [groups, query],
  );

  const onToggle = useCallback(
    (id: string) => {
      change((sites) => toggle(sites, id));
    },
    [change],
  );
  const onPlace = useCallback(
    (id: string) => {
      open({ place: id });
    },
    [open],
  );
  const setMode = (next: ChoiceMode) => {
    change((sites) => ({ ...sites, mode: next }));
    setFirst(draft[next].filter(isKnownSite));
  };
  const add = (domain: string) => {
    change((sites) => (chosen(sites).includes(domain) ? sites : toggle(sites, domain)));
    setOwn((all) => (all.includes(domain) ? all : [...all, domain]));
    // Добавленное видно сразу: сверху, среди отмеченных.
    setFirst((ids) => (ids.includes(domain) ? ids : [...ids, domain]));
    setQuery('');
    close();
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
  const about = [
    marked.size === 0 && mode === 'only' ? t('sites.mode.empty') : '',
    chosen(settings.apps).length ? t('sites.mode.apps') : '',
  ];
  const when = android ? t(on ? 'sites.mode.applyOn' : 'apps.mode.apply') : t(on ? 'apps.mode.applyOnDesktop' : 'apps.mode.applyDesktop');
  const addButton = (
    <Button
      variant="secondary"
      size="sm"
      onClick={() => {
        open({ add: query.includes('.') ? query.trim() : '' });
      }}
    >
      {t('sites.add.action')}
    </Button>
  );

  return (
    <PickScreen title={t('sites.title')} search={t('sites.search')} query={query} onQuery={setQuery} action={addButton}>
      {ignored ? (
        <Notice tone="danger" title={t('sites.ignored.title')}>
          {t('apps.ignored.text')}
        </Notice>
      ) : idle ? (
        <Notice tone="danger" title={t('place.idle.title')}>
          {t('place.idle.text')}
        </Notice>
      ) : null}
      {query ? null : (
        <ModeGroup
          title={t('sites.mode.title')}
          footer={[when, ...about].filter(Boolean).join(' ')}
          mode={mode}
          onChange={setMode}
          except={t('sites.mode.exceptText')}
          only={t('sites.mode.onlyText')}
        />
      )}
      {shown.map((g) => (
        <ListGroup key={g.id} title={g.title} label={g.title} role="group">
          {g.ids.map((id) => {
            const place = placeView(id);
            const apart = apartNames(id, locale);
            return (
              <PickRow
                key={id}
                id={id}
                name={siteName(id, locale)}
                note={place.note && marked.has(id) ? place.note : apart ? t('sites.apart', { names: apart }) : undefined}
                icon={serviceIcon(id)}
                framed
                checked={marked.has(id)}
                place={place.name}
                country={place.country}
                onToggle={onToggle}
                onPlace={onPlace}
              />
            );
          })}
        </ListGroup>
      ))}
      {shown.length ? null : (
        <div className="servers__empty">
          <p className="headline">{t('apps.notFound')}</p>
          <p className="body">{t('sites.add.missing')}</p>
        </div>
      )}
      {over && 'add' in over ? <AddSite start={over.add} onAdd={add} onClose={close} /> : null}
      {over && 'place' in over ? (
        <PlaceSheet
          name={siteName(over.place, locale)}
          text={t('sites.place')}
          id={over.place}
          choice={draft}
          other={settings.apps}
          onChoose={(place) => {
            change((sites) => setPlace(sites, over.place, place));
          }}
          onClose={close}
        />
      ) : null}
    </PickScreen>
  );
}
