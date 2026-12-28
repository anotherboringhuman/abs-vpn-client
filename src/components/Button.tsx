// Button из design/system: primary — одна на экран; md = 52px, sm = 40px.
import type { ButtonHTMLAttributes, ReactElement, Ref } from 'react';
import { cx } from './cx';
import { Icon, type IconName } from './Icon';

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: 'primary' | 'secondary' | 'ghost' | 'danger';
  size?: 'md' | 'sm';
  block?: boolean;
  loading?: boolean;
  icon?: IconName;
  iconRight?: IconName;
  ref?: Ref<HTMLButtonElement>;
}

export function Button({
  variant = 'primary',
  size = 'md',
  block,
  loading,
  icon,
  iconRight,
  children,
  className,
  disabled,
  ...rest
}: ButtonProps): ReactElement {
  return (
    <button
      type="button"
      {...rest}
      className={cx('abs-btn', `abs-btn--${variant}`, `abs-btn--${size}`, block && 'abs-btn--block', loading && 'is-loading', className)}
      disabled={disabled === true || loading === true}
      aria-busy={loading ? true : undefined}
    >
      {loading ? <span className="abs-spinner" aria-hidden="true" /> : icon ? <Icon name={icon} size={20} /> : null}
      {children != null ? <span>{children}</span> : null}
      {iconRight && !loading ? <Icon name={iconRight} size={20} /> : null}
    </button>
  );
}
