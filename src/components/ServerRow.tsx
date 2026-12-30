// Строка сервера по design/static/*-servers.html и *-home.html: флаг 28×28 или плашка со звездой
// у «Лучшей локации», название с метками, протокол, задержка серым моноширинным, галочка.
// ServerRow — пункт списка (radio), ServerLink — строка «СЕРВЕР» на главной (переход к списку).
import { memo, type KeyboardEvent, type KeyboardEventHandler, type MouseEventHandler, type ReactElement } from 'react';
import { useI18n } from '../i18n';
import type { Latency } from '../vpn/types';
import { cx } from './cx';
import { Flag } from './Flag';
import { Icon } from './Icon';
import { MarkerIcon } from './MarkerIcon';

export interface ServerView {
  /**
   * best — плашка со звездой вместо флага. direct и main — не серверы, а «Без VPN» и «как на
   * главной» в выборе локации.
   */
  kind: 'best' | 'server' | 'direct' | 'main';
  name: string;
  country: string | null;
  protocol: string | null;
  markers: string[];
  latency: Latency | undefined;
}

function LatencyText({ latency }: { latency: Latency | undefined }): ReactElement | null {
  const { t } = useI18n();
  if (!latency) return <span className="abs-server__latency" />;
  if (latency.state === 'checking')
    return (
      <span className="abs-server__latency">
        <span className="abs-server__probe" />
      </span>
    );
  if (latency.state === 'down') return <span className="abs-server__latency is-down">{t('servers.unavailable')}</span>;
  return <span className="abs-server__latency">{t('servers.ms', { n: latency.ms })}</span>;
}

/** Текст для читалки экрана: «Нидерланды, VLESS, 24 мс, Gemini, торренты». */
export function useServerLabel(view: ServerView): string {
  const { t } = useI18n();
  const parts = [view.name];
  if (view.protocol) parts.push(view.protocol);
  if (view.latency?.state === 'ok') parts.push(t('servers.ms', { n: view.latency.ms }));
  if (view.latency?.state === 'down') parts.push(t('servers.unavailable'));
  if (view.latency?.state === 'checking') parts.push(t('servers.checking'));
  for (const m of view.markers) if (m === 'gemini' || m === 'torrent') parts.push(t(`servers.marker.${m}`));
  return parts.join(', ');
}

const LEADS = { best: 'star', server: 'globe', direct: 'shield-off', main: 'shield' } as const;

function Lead({ view }: { view: ServerView }): ReactElement {
  if (!view.country)
    return (
      <span className={cx('abs-server__lead', view.kind === 'best' ? 'is-best' : 'is-empty')} aria-hidden="true">
        <Icon name={LEADS[view.kind]} size={18} filled={view.kind === 'best'} />
      </span>
    );
  return <Flag code={view.country} />;
}

function Text({ view }: { view: ServerView }): ReactElement {
  const { t } = useI18n();
  return (
    <span className="abs-server__text">
      <span className="abs-server__name">
        <span className="headline abs-row__title">{view.name}</span>
        {view.markers.map((m) =>
          m === 'gemini' || m === 'torrent' ? <MarkerIcon key={m} id={m} title={t(`servers.marker.${m}`)} /> : null,
        )}
      </span>
      {view.protocol ? <span className="caption abs-row__sub">{view.protocol}</span> : null}
    </span>
  );
}

export interface ServerRowProps {
  /** null — «Лучшая локация». */
  id: string | null;
  view: ServerView;
  selected: boolean;
  disabled?: boolean;
  tabIndex: number;
  /** Обработчики должны быть постоянными: иначе перерисуются все строки. */
  onChoose: (id: string | null) => void;
  onKeyDown: KeyboardEventHandler<HTMLButtonElement>;
}

function sameView(a: ServerView, b: ServerView): boolean {
  return (
    a.kind === b.kind &&
    a.name === b.name &&
    a.country === b.country &&
    a.protocol === b.protocol &&
    a.markers.join() === b.markers.join() &&
    a.latency?.state === b.latency?.state &&
    (a.latency?.state === 'ok' ? a.latency.ms : 0) === (b.latency?.state === 'ok' ? b.latency.ms : 0)
  );
}

/** Во время проверки ответы приходят по одному: перерисовывается только строка, где что-то изменилось. */
export const ServerRow = memo(ServerRowView, (a, b) => {
  return (
    a.id === b.id &&
    a.selected === b.selected &&
    a.disabled === b.disabled &&
    a.tabIndex === b.tabIndex &&
    a.onChoose === b.onChoose &&
    a.onKeyDown === b.onKeyDown &&
    sameView(a.view, b.view)
  );
});

/** Стрелки двигают фокус по всему списку серверов, Tab попадает только на выбранную строку. */
export function moveInList(e: KeyboardEvent<HTMLButtonElement>, list: HTMLElement | null) {
  const rows = Array.from(list?.querySelectorAll<HTMLButtonElement>('[role="radio"]:not(:disabled)') ?? []);
  const i = rows.indexOf(e.currentTarget);
  const next =
    e.key === 'ArrowDown' ? rows[i + 1] : e.key === 'ArrowUp' ? rows[i - 1] : e.key === 'Home' ? rows[0] : e.key === 'End' ? rows[rows.length - 1] : undefined;
  if (!next) return;
  e.preventDefault();
  next.focus();
}

function ServerRowView({ id, view, selected, disabled, tabIndex, onChoose, onKeyDown }: ServerRowProps): ReactElement {
  const label = useServerLabel(view);
  return (
    <button
      type="button"
      className={cx('abs-row', 'abs-server', 'abs-server--grid', selected && 'is-selected')}
      role="radio"
      aria-checked={selected}
      aria-label={label}
      disabled={disabled}
      tabIndex={tabIndex}
      data-server={id ?? 'best'}
      onClick={() => {
        onChoose(id);
      }}
      onKeyDown={onKeyDown}
    >
      <Lead view={view} />
      <Text view={view} />
      <LatencyText latency={view.latency} />
      <span className="abs-server__check">{selected ? <Icon name="check" size={20} strokeWidth={2.25} /> : null}</span>
    </button>
  );
}

/** Без `onClick` — просто строка: список серверов стоит рядом, вести некуда. */
export function ServerLink({ view, onClick }: { view: ServerView; onClick?: MouseEventHandler<HTMLButtonElement> }): ReactElement {
  const { t } = useI18n();
  const label = useServerLabel(view);
  if (!onClick) {
    return (
      <div className="abs-row abs-server abs-server--grid abs-server--link abs-server--still">
        <Lead view={view} />
        <Text view={view} />
        <LatencyText latency={view.latency} />
      </div>
    );
  }
  return (
    <button type="button" className="abs-row abs-server abs-server--grid abs-server--link" aria-label={t('home.server.aria', { name: label })} onClick={onClick}>
      <Lead view={view} />
      <Text view={view} />
      <LatencyText latency={view.latency} />
      <span className="abs-setting__chev abs-server__check">
        <Icon name="chevron-right" size={20} />
      </span>
    </button>
  );
}
