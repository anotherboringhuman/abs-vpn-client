// Выбор локации для одного приложения или сайта: тот же список, что на экране «Серверы», а над ним —
// вариант без своей локации.
import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type ReactElement } from 'react';
import { useI18n } from '../i18n';
import { livePlaces, MAX_PLACES, setPlace } from '../state/choice';
import { useKnownPlaces, useServerGroups } from '../state/hooks';
import { useClient, useSnapshot } from '../vpn/context';
import type { Choice } from '../vpn/types';
import { Notice, TextField } from './Controls';
import { ListGroup } from './Lists';
import { moveInList, ServerRow } from './ServerRow';
import { Sheet } from './Sheet';

/** Строка «без своей локации» в списке. Серверы так не называются: в их id пробелов нет. */
const NONE = ' ';

export interface PlaceSheetProps {
  name: string;
  /** Что выбираем и выбор с соседнего экрана: локации у них общие. */
  id: string;
  choice: Choice;
  other: Choice;
  text: string;
  onChoose: (place: string | null) => void;
  onClose: () => void;
}

export function PlaceSheet({ name, id, choice, other, text, onChoose, onClose }: PlaceSheetProps): ReactElement {
  const { t } = useI18n();
  const client = useClient();
  const snap = useSnapshot();
  const [query, setQuery] = useState('');
  const groups = useServerGroups(query);
  const list = useRef<HTMLDivElement>(null);
  const value = choice.places[id] ?? NONE;
  const best = snap.list.best?.id;

  // Своё место этого приложения освободится: новую локацию можно взять, даже если заняты все.
  // Пропавшие из подписки места не занимают.
  const used = livePlaces(useKnownPlaces(), setPlace(choice, id, null), other);
  const full = used.size >= MAX_PLACES;

  useEffect(() => {
    client.checkLatency([], false);
  }, [client]);
  useEffect(() => {
    const row = list.current?.querySelector<HTMLElement>('[aria-checked="true"]');
    row?.focus({ preventScroll: true });
    row?.scrollIntoView({ block: 'center' });
  }, []);

  const choose = useCallback(
    (row: string | null) => {
      onChoose(row === NONE ? null : (row ?? best ?? null));
      onClose();
    },
    [onChoose, onClose, best],
  );
  const onKey = useCallback((e: KeyboardEvent<HTMLButtonElement>) => {
    moveInList(e, list.current);
  }, []);

  const none = choice.mode === 'except' ? 'direct' : 'main';
  const locked = (server: string) => full && !used.has(server) && server !== value;
  // «Лучшая локация» в списке — строка без id. Первой доступной строке — ход с клавиатуры.
  const rows = groups.flatMap((g) => g.rows.map((r) => r.id ?? best ?? '')).filter((server) => !locked(server));
  const focus = !query && !rows.includes(value) ? NONE : rows.includes(value) ? value : rows[0];
  return (
    <Sheet
      title={name}
      text={text}
      onClose={onClose}
      head={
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
      }
    >
      {full && !query ? <Notice title={t('place.limit.title', { n: MAX_PLACES })}>{t('place.limit.text')}</Notice> : null}
      <div ref={list} className="servers__list">
        {query ? null : (
          <ListGroup role="radiogroup" label={text}>
            <ServerRow
              id={NONE}
              view={{ kind: none, name: t(none === 'direct' ? 'apps.mark.except' : 'apps.mark.only'), country: null, protocol: t(`place.${none}`), markers: [], latency: undefined }}
              selected={value === NONE}
              tabIndex={focus === NONE ? 0 : -1}
              onChoose={choose}
              onKeyDown={onKey}
            />
          </ListGroup>
        )}
        {groups.map((g) => (
          <ListGroup key={g.key} title={g.title} role="radiogroup" label={g.key === 'auto' ? t('servers.autoLabel') : g.title}>
            {g.rows.map((r) => {
              const server = r.id ?? best ?? '';
              return (
                <ServerRow
                  key={server}
                  id={r.id}
                  view={r.view}
                  selected={server === value}
                  disabled={locked(server)}
                  tabIndex={server === focus ? 0 : -1}
                  onChoose={choose}
                  onKeyDown={onKey}
                />
              );
            })}
          </ListGroup>
        ))}
        {groups.length === 0 && query ? <p className="body servers__nothing">{t('servers.notFound')}</p> : null}
      </div>
    </Sheet>
  );
}
