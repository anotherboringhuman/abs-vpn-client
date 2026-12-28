import type * as React from 'react';

export type IconName =
  | 'power' | 'shield' | 'shield-check' | 'globe' | 'check' | 'chevron-right' | 'chevron-left'
  | 'settings' | 'lock' | 'bolt' | 'copy' | 'info' | 'alert' | 'user' | 'search' | 'close' | 'star';

export type ConnectionState = 'off' | 'connecting' | 'on';

export interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  /** primary — одна на экран. */
  variant?: 'primary' | 'secondary' | 'ghost' | 'danger';
  /** md = 52px, sm = 40px. */
  size?: 'md' | 'sm';
  block?: boolean;
  loading?: boolean;
  icon?: IconName;
  iconRight?: IconName;
}
export declare function Button(props: ButtonProps): React.ReactElement;

export interface ConnectButtonProps {
  state?: ConnectionState;
  onClick?: React.MouseEventHandler<HTMLButtonElement>;
  /** Диаметр в px, по умолчанию 168 (size-connect). */
  size?: number;
  disabled?: boolean;
  'aria-label'?: string;
}
export declare function ConnectButton(props: ConnectButtonProps): React.ReactElement;

export interface ConnectionStatusProps {
  state?: ConnectionState;
  /** Заменяет «Не защищено / Подключение… / Защищено». */
  title?: React.ReactNode;
  server?: React.ReactNode;
  ip?: string;
  /** Таймер сессии чч:мм:сс, показывается только при state="on". */
  time?: string;
}
export declare function ConnectionStatus(props: ConnectionStatusProps): React.ReactElement;

export interface ListGroupProps {
  title?: React.ReactNode;
  footer?: React.ReactNode;
  role?: string;
  children?: React.ReactNode;
}
export declare function ListGroup(props: ListGroupProps): React.ReactElement;

export interface ServerRowProps {
  /** ISO-код страны или "AUTO". */
  code: string;
  country: React.ReactNode;
  city?: React.ReactNode;
  /** Пинг в мс; без него сигнал скрыт. */
  ping?: number;
  selected?: boolean;
  disabled?: boolean;
  onClick?: React.MouseEventHandler<HTMLButtonElement>;
}
export declare function ServerRow(props: ServerRowProps): React.ReactElement;

export interface SettingRowProps {
  title: React.ReactNode;
  description?: React.ReactNode;
  icon?: IconName;
  /** Обычно <Switch/>. Не вместе с onClick. */
  control?: React.ReactNode;
  value?: React.ReactNode;
  /** Строка-переход: появится шеврон. */
  onClick?: React.MouseEventHandler<HTMLButtonElement>;
}
export declare function SettingRow(props: SettingRowProps): React.ReactElement;

export interface SwitchProps extends Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, 'onChange'> {
  checked?: boolean;
  onChange?: (next: boolean) => void;
  /** Доступное имя, если рядом нет видимой подписи. */
  label?: string;
}
export declare function Switch(props: SwitchProps): React.ReactElement;

export interface SegmentedProps {
  options: Array<string | { value: string; label: React.ReactNode }>;
  value?: string;
  onChange?: (value: string) => void;
  label?: string;
}
export declare function Segmented(props: SegmentedProps): React.ReactElement;

export interface TextFieldProps extends React.InputHTMLAttributes<HTMLInputElement> {
  label?: React.ReactNode;
  hint?: React.ReactNode;
  error?: React.ReactNode;
  mono?: boolean;
  action?: React.ReactNode;
}
export declare function TextField(props: TextFieldProps): React.ReactElement;

export interface PlanCardProps {
  title: React.ReactNode;
  price: React.ReactNode;
  period?: React.ReactNode;
  note?: React.ReactNode;
  badge?: React.ReactNode;
  selected?: boolean;
  onClick?: React.MouseEventHandler<HTMLButtonElement>;
}
export declare function PlanCard(props: PlanCardProps): React.ReactElement;

export interface BadgeProps {
  tone?: 'neutral' | 'inverse' | 'outline';
  icon?: IconName;
  children?: React.ReactNode;
}
export declare function Badge(props: BadgeProps): React.ReactElement;

export interface NoticeProps {
  tone?: 'neutral' | 'danger';
  title?: React.ReactNode;
  icon?: IconName;
  action?: React.ReactNode;
  children?: React.ReactNode;
}
export declare function Notice(props: NoticeProps): React.ReactElement;

export interface IconProps {
  name: IconName;
  size?: number;
  strokeWidth?: number;
  title?: string;
  className?: string;
}
export declare function Icon(props: IconProps): React.ReactElement;

declare global {
  interface Window {
    ABS: {
      Button: typeof Button; ConnectButton: typeof ConnectButton; ConnectionStatus: typeof ConnectionStatus;
      ListGroup: typeof ListGroup; ServerRow: typeof ServerRow; SettingRow: typeof SettingRow; Switch: typeof Switch;
      Segmented: typeof Segmented; TextField: typeof TextField; PlanCard: typeof PlanCard; Badge: typeof Badge;
      Notice: typeof Notice; Icon: typeof Icon;
    };
  }
}
