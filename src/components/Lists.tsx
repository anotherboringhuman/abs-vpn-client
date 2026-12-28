// ListGroup и SettingRow из design/system. Заголовок группы — h2, как в design/static.
import type { MouseEventHandler, ReactElement, ReactNode } from 'react';
import { cx } from './cx';
import { Icon, type IconName } from './Icon';

export interface ListGroupProps {
  title?: ReactNode;
  footer?: ReactNode;
  role?: string;
  /** Доступное имя для role="radiogroup". */
  label?: string;
  /** Без фона surface-2: для Segmented и своих блоков под заголовком. */
  bare?: boolean;
  className?: string;
  children?: ReactNode;
}

export function ListGroup({ title, footer, role, label, bare, className, children }: ListGroupProps): ReactElement {
  return (
    <section className={cx('abs-group', className)}>
      {title ? <h2 className="abs-group__title label">{title}</h2> : null}
      {bare ? (
        children
      ) : (
        <div className="abs-group__body" role={role} aria-label={label}>
          {children}
        </div>
      )}
      {footer ? <div className="caption abs-group__footer">{footer}</div> : null}
    </section>
  );
}

/** Заготовка строки, пока список загружается. */
export function SkeletonRow(): ReactElement {
  return (
    <div className="abs-row abs-skeleton" aria-hidden="true">
      <span className="abs-skeleton__flag" />
      <span className="abs-skeleton__text">
        <span className="abs-skeleton__line" />
        <span className="abs-skeleton__line" />
      </span>
    </div>
  );
}

export interface SettingRowProps {
  title: ReactNode;
  description?: ReactNode;
  /** Описание моноширинным (ключ). */
  monoDescription?: boolean;
  icon?: IconName;
  /** Switch или кнопка. Не вместе с onClick. */
  control?: ReactNode;
  value?: ReactNode;
  /** Строка-переход: появится шеврон. */
  onClick?: MouseEventHandler<HTMLButtonElement>;
  /** Ссылка наружу: вместо шеврона стрелка. */
  external?: boolean;
}

export function SettingRow({ title, description, monoDescription, icon, control, value, onClick, external }: SettingRowProps): ReactElement {
  const interactive = !!onClick && !control;
  const content = (
    <>
      {icon ? (
        <span className="abs-setting__icon">
          <Icon name={icon} size={22} />
        </span>
      ) : null}
      <span className="abs-row__text">
        <span className="headline abs-row__title">{title}</span>
        {description ? <span className={cx('abs-row__sub', monoDescription ? 'mono-small' : 'caption')}>{description}</span> : null}
      </span>
      {value ? <span className="body abs-setting__value">{value}</span> : null}
      {control ?? null}
      {interactive ? <Icon name={external ? 'external' : 'chevron-right'} size={20} className="abs-setting__chev" /> : null}
    </>
  );
  return interactive ? (
    <button type="button" className="abs-row abs-setting is-link" onClick={onClick}>
      {content}
    </button>
  ) : (
    <div className="abs-row abs-setting">{content}</div>
  );
}
