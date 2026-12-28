// ConnectButton и ConnectionStatus из design/system. Тексты — из локалей.
import type { MouseEventHandler, ReactElement, ReactNode, Ref } from 'react';
import { useI18n } from '../i18n';
import type { ConnectionState } from '../vpn/types';
import { cx } from './cx';
import { Icon } from './Icon';

export interface ConnectButtonProps {
  state: ConnectionState;
  onClick?: MouseEventHandler<HTMLButtonElement>;
  /** Диаметр в px, по умолчанию 168 (size-connect). */
  size?: number;
  disabled?: boolean;
  ref?: Ref<HTMLButtonElement>;
}

export function ConnectButton({ state, onClick, size = 168, disabled, ref }: ConnectButtonProps): ReactElement {
  const { t } = useI18n();
  return (
    <button
      ref={ref}
      type="button"
      className={cx('abs-connect', `abs-connect--${state}`)}
      style={{ width: size, height: size }}
      onClick={onClick}
      disabled={disabled}
      aria-label={t(`connect.${state}`)}
    >
      {state === 'connecting' ? <span className="abs-connect__ring" aria-hidden="true" /> : null}
      {/* Чётный размер: значок встаёт ровно по центру круга, без половины пикселя. */}
      <Icon name="power" size={Math.round(size * 0.145) * 2} strokeWidth={2} />
    </button>
  );
}

export interface ConnectionStatusProps {
  state: ConnectionState;
  /** Таймер чч:мм:сс, показывается только при state="on". Сервера рядом нет: он назван в строке ниже кнопки. */
  time?: string;
  /** Строка под таймером. null — показывать нечего, но место занято: кнопка не прыгает. */
  note?: ReactNode;
}

export function ConnectionStatus({ state, time, note }: ConnectionStatusProps): ReactElement {
  const { t } = useI18n();
  return (
    <div className={cx('abs-status', `abs-status--${state}`)}>
      {/* Читалка экрана объявляет только смену состояния. Таймер внутри живой области она
          перечитывала бы каждую секунду. */}
      <h1 className="display abs-status__title">
        <span role="status">{t(`status.${state}`)}</span>
      </h1>
      {time && state === 'on' ? (
        <div className="caption abs-status__meta">
          <span className="mono">{time}</span>
        </div>
      ) : (
        // Пустая строка держит высоту блока: иначе при выключении всё над кнопкой сдвигается.
        <div className="caption abs-status__meta abs-status__meta--empty" aria-hidden="true">
          {' '}
        </div>
      )}
      {note === undefined ? null : (
        <div className={cx('caption', 'abs-status__meta', !note && 'abs-status__meta--empty')} aria-hidden={note ? undefined : true}>
          {note ?? ' '}
        </div>
      )}
    </div>
  );
}
