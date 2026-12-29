// Switch, Segmented, TextField, Badge, Notice из design/system.
import { useId, type ButtonHTMLAttributes, type Ref, type InputHTMLAttributes, type KeyboardEvent, type ReactElement, type ReactNode } from 'react';
import { cx } from './cx';
import { Icon, type IconName } from './Icon';

export interface SwitchProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'onChange'> {
  checked: boolean;
  onChange?: (next: boolean) => void;
  /** Доступное имя, если рядом нет видимой подписи. */
  label?: string;
}

export function Switch({ checked, onChange, label, className, ...rest }: SwitchProps): ReactElement {
  return (
    <button
      {...rest}
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      className={cx('abs-switch', checked && 'is-on', className)}
      onClick={() => onChange?.(!checked)}
    >
      <span className="abs-switch__thumb" />
    </button>
  );
}

export interface SegmentedProps<T extends string> {
  options: { value: T; label: ReactNode }[];
  value: T;
  onChange?: (value: T) => void;
  label?: string;
}

/** Стрелки переключают радиокнопки, фокус идёт следом. */
export function radioKeys<T extends string>(options: { value: T }[], value: T, onChange: ((value: T) => void) | undefined) {
  return (e: KeyboardEvent<HTMLDivElement>) => {
    const step = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const i = options.findIndex((o) => o.value === value);
    const next = options[(i + step + options.length) % options.length];
    if (!next) return;
    onChange?.(next.value);
    const buttons = e.currentTarget.querySelectorAll<HTMLButtonElement>('[role="radio"]');
    buttons[options.indexOf(next)]?.focus();
  };
}

/** Группа радиокнопок: Tab попадает на выбранную, стрелки переключают. */
export function Segmented<T extends string>({ options, value, onChange, label }: SegmentedProps<T>): ReactElement {
  return (
    <div className="abs-seg" role="radiogroup" aria-label={label} onKeyDown={radioKeys(options, value, onChange)}>
      {options.map((o) => {
        const on = o.value === value;
        return (
          <button
            key={o.value}
            type="button"
            role="radio"
            aria-checked={on}
            tabIndex={on ? 0 : -1}
            className={cx('abs-seg__item', on && 'is-on')}
            onClick={() => onChange?.(o.value)}
          >
            {o.label}
          </button>
        );
      })}
    </div>
  );
}

export interface ChoiceListProps<T extends string> {
  options: { value: T; label: ReactNode; text: ReactNode }[];
  value: T;
  onChange?: (value: T) => void;
  label: string;
}

/** То же, что Segmented, но строками с пояснением: для вариантов, которым мало одного слова. */
export function ChoiceList<T extends string>({ options, value, onChange, label }: ChoiceListProps<T>): ReactElement {
  return (
    <div className="abs-choice" role="radiogroup" aria-label={label} onKeyDown={radioKeys(options, value, onChange)}>
      {options.map((o) => {
        const on = o.value === value;
        return (
          <button key={o.value} type="button" role="radio" aria-checked={on} tabIndex={on ? 0 : -1} className="abs-row" onClick={() => onChange?.(o.value)}>
            <span className="abs-row__text">
              <span className="headline abs-row__title">{o.label}</span>
              <span className="caption abs-row__sub">{o.text}</span>
            </span>
            <span className="abs-server__check">{on ? <Icon name="check" size={20} strokeWidth={2.25} /> : null}</span>
          </button>
        );
      })}
    </div>
  );
}

export interface TextFieldProps extends InputHTMLAttributes<HTMLInputElement> {
  label?: ReactNode;
  hint?: ReactNode;
  error?: ReactNode;
  mono?: boolean;
  action?: ReactNode;
  ref?: Ref<HTMLInputElement>;
}

export function TextField({ label, hint, error, mono, action, className, id: givenId, ref, ...rest }: TextFieldProps): ReactElement {
  const autoId = useId();
  const id = givenId ?? autoId;
  const desc = error ?? hint;
  return (
    <div className={cx('abs-field', error ? 'is-error' : false, className)}>
      {label ? (
        <label className="body-strong abs-field__label" htmlFor={id}>
          {label}
        </label>
      ) : null}
      <div className="abs-field__box">
        <input
          type="text"
          {...rest}
          ref={ref}
          id={id}
          className={cx('abs-field__input', mono && 'is-mono')}
          aria-invalid={error ? true : undefined}
          aria-describedby={desc ? `${id}-d` : undefined}
        />
        {action ?? null}
      </div>
      {desc ? (
        <div id={`${id}-d`} className="caption abs-field__desc" aria-live={error ? 'polite' : undefined}>
          {error ? <Icon name="alert" size={16} /> : null}
          <span>{desc}</span>
        </div>
      ) : null}
    </div>
  );
}

export interface BadgeProps {
  tone?: 'neutral' | 'inverse' | 'outline';
  icon?: IconName;
  children?: ReactNode;
}

export function Badge({ tone = 'neutral', icon, children }: BadgeProps): ReactElement {
  return (
    <span className={cx('label', 'abs-badge', `abs-badge--${tone}`)}>
      {icon ? <Icon name={icon} size={12} strokeWidth={2.25} /> : null}
      {children}
    </span>
  );
}

export interface NoticeProps {
  tone?: 'neutral' | 'danger';
  title?: ReactNode;
  icon?: IconName;
  action?: ReactNode;
  children?: ReactNode;
}

export function Notice({ tone = 'neutral', title, icon, action, children }: NoticeProps): ReactElement {
  return (
    <div className={cx('abs-notice', `abs-notice--${tone}`)} role={tone === 'danger' ? 'alert' : 'status'}>
      <span className="abs-notice__icon">
        <Icon name={icon ?? (tone === 'danger' ? 'alert' : 'info')} size={22} />
      </span>
      <div className="abs-notice__text">
        {title ? <div className="headline abs-notice__title">{title}</div> : null}
        {children ? <div className="body abs-notice__body">{children}</div> : null}
        {action ? <div className="abs-notice__action">{action}</div> : null}
      </div>
    </div>
  );
}
