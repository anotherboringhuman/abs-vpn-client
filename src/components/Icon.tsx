// Icon из design/system/components.js: сетка 24, линия 1.75, скруглённые концы.
// Добавлены refresh, calendar, gemini, torrent, external — они есть в макете экранов; apps, sites, shield-off — свои.
// Рисунок стоит по центру сетки (12, 12): сдвигать значки по месту в CSS не нужно. Прямые линии —
// на целых клетках, иначе на обычном мониторе они размываются.
import type { CSSProperties, ReactElement } from 'react';
import { cx } from './cx';

type Part = ['path', { d: string }] | ['circle', { cx: number; cy: number; r: number }] | ['rect', { x: number; y: number; width: number; height: number; rx: number }];

const ICONS = {
  power: [['path', { d: 'M12 3v8' }], ['path', { d: 'M6.3 6.8a8 8 0 1 0 11.4 0' }]],
  shield: [['path', { d: 'M12 3l7 3v5c0 4.5-3 8.3-7 10-4-1.7-7-5.5-7-10V6l7-3z' }]],
  'shield-check': [['path', { d: 'M12 3l7 3v5c0 4.5-3 8.3-7 10-4-1.7-7-5.5-7-10V6l7-3z' }], ['path', { d: 'M9 12l2 2 4-4' }]],
  'shield-off': [['path', { d: 'M12 3l7 3v5c0 4.5-3 8.3-7 10-4-1.7-7-5.5-7-10V6l7-3z' }], ['path', { d: 'M4 4l16 16' }]],
  globe: [
    ['circle', { cx: 12, cy: 12, r: 9 }],
    ['path', { d: 'M3 12h18' }],
    ['path', { d: 'M12 3c2.5 2.6 3.8 5.6 3.8 9s-1.3 6.4-3.8 9c-2.5-2.6-3.8-5.6-3.8-9S9.5 5.6 12 3z' }],
  ],
  check: [['path', { d: 'M5 12.25l4.5 4.5L19 7.25' }]],
  'chevron-right': [['path', { d: 'M8.5 5l7 7-7 7' }]],
  'chevron-down': [['path', { d: 'M5 8.5l7 7 7-7' }]],
  'chevron-left': [['path', { d: 'M15.5 5l-7 7 7 7' }]],
  // Верхний кружок слева: справа вверху место для точки «есть новая версия».
  settings: [['path', { d: 'M4 7h2M10 7h10M4 17h8M16 17h4' }], ['circle', { cx: 8, cy: 7, r: 2 }], ['circle', { cx: 14, cy: 17, r: 2 }]],
  lock: [['rect', { x: 5, y: 11, width: 14, height: 9, rx: 2 }], ['path', { d: 'M8 11V8a4 4 0 0 1 8 0v3' }]],
  bolt: [['path', { d: 'M13.5 3l-8 10.5h6l-1 7.5 8-10.5h-6l1-7.5z' }]],
  copy: [['rect', { x: 8, y: 8, width: 12, height: 12, rx: 2 }], ['path', { d: 'M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2' }]],
  info: [['circle', { cx: 12, cy: 12, r: 9 }], ['path', { d: 'M12 11v5M12 7.5v.5' }]],
  alert: [['path', { d: 'M12 3.5L2.8 19.5h18.4L12 3.5z' }], ['path', { d: 'M12 10v4M12 17v.5' }]],
  user: [['circle', { cx: 12, cy: 8, r: 4 }], ['path', { d: 'M4 20c0-3.6 3.6-5.5 8-5.5s8 1.9 8 5.5' }]],
  search: [['circle', { cx: 11, cy: 11, r: 7 }], ['path', { d: 'M20 20l-4-4' }]],
  close: [['path', { d: 'M6 6l12 12M18 6L6 18' }]],
  /** «Внешний вид»: капля краски. */
  drop: [['path', { d: 'M12 3.5c3.6 4 6 7.1 6 10.5a6 6 0 0 1-12 0c0-3.4 2.4-6.5 6-10.5z' }]],
  sort: [['path', { d: 'M4 7h16M4 12h11M4 17h6' }]],
  star: [['path', { d: 'M12 3.5l2.6 5.3 5.9.9-4.3 4.1 1 5.8-5.2-2.7-5.2 2.7 1-5.8-4.3-4.1 5.9-.9z' }]],
  refresh: [
    ['path', { d: 'M20 12a8 8 0 0 1-14.3 4.9' }],
    ['path', { d: 'M4 12a8 8 0 0 1 14.3-4.9' }],
    ['path', { d: 'M18.5 3.5v4h-4' }],
    ['path', { d: 'M5.5 20.5v-4h4' }],
  ],
  calendar: [['rect', { x: 4, y: 5, width: 16, height: 16, rx: 2 }], ['path', { d: 'M4 10h16M8 3v4M16 3v4' }]],
  apps: [
    ['rect', { x: 4, y: 4, width: 6, height: 6, rx: 1.5 }],
    ['rect', { x: 14, y: 4, width: 6, height: 6, rx: 1.5 }],
    ['rect', { x: 4, y: 14, width: 6, height: 6, rx: 1.5 }],
    ['rect', { x: 14, y: 14, width: 6, height: 6, rx: 1.5 }],
  ],
  /** «Сайты»: окно браузера. */
  sites: [['rect', { x: 3, y: 4, width: 18, height: 16, rx: 2.5 }], ['path', { d: 'M3 9h18M6.5 6.5v0M9.5 6.5v0' }]],
  gemini: [['path', { d: 'M12 4c.8 4.6 3.4 7.2 8 8-4.6.8-7.2 3.4-8 8-.8-4.6-3.4-7.2-8-8 4.6-.8 7.2-3.4 8-8z' }]],
  torrent: [['path', { d: 'M8 4v16M4.5 16.5 8 20l3.5-3.5' }], ['path', { d: 'M16 20V4M12.5 7.5 16 4l3.5 3.5' }]],
  message: [['path', { d: 'M4 4h16v12H10l-5 4v-4H4z' }]],
  document: [['path', { d: 'M6 3h7l5 5v13H6z' }], ['path', { d: 'M13 3v5h5M9 13h6M9 17h6' }]],
  external: [['path', { d: 'M14 4h6v6' }], ['path', { d: 'M20 4l-9 9' }], ['path', { d: 'M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5' }]],
} satisfies Record<string, Part[]>;

export type IconName = keyof typeof ICONS;

export interface IconProps {
  name: IconName;
  size?: number;
  strokeWidth?: number;
  /** Залить рисунок целиком, а не только обвести. */
  filled?: boolean;
  title?: string;
  className?: string | undefined;
  style?: CSSProperties;
}

export function Icon({ name, size = 24, strokeWidth = 1.75, filled, title, className, style }: IconProps): ReactElement {
  const parts: Part[] = ICONS[name];
  return (
    <svg
      className={cx('abs-icon', className)}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill={filled ? 'currentColor' : 'none'}
      stroke="currentColor"
      strokeWidth={strokeWidth}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden={title ? undefined : true}
      role={title ? 'img' : undefined}
      style={style}
    >
      {title ? <title>{title}</title> : null}
      {parts.map(([tag, attrs], i) => {
        if (tag === 'path') return <path key={i} {...attrs} />;
        if (tag === 'circle') return <circle key={i} {...attrs} />;
        return <rect key={i} {...attrs} />;
      })}
    </svg>
  );
}
