// «Внешний вид»: какие бывают палитры и где показывать список серверов.
import type { Palette, Settings } from '../vpn/types';
import type { Layout } from './hooks';

/** Порядок — как на экране. Цвета — в src/design/palettes.css, «classic» — сам tokens.css. */
export const PALETTES: readonly Palette[] = ['classic', 'ocean', 'forest', 'lilac', 'amber', 'rose'];

/** Список серверов стоит на главной, вкладки «Серверы» нет. Только на компьютере: на телефоне нет места. */
export function serversOnHome(settings: Settings, layout: Layout): boolean {
  return layout.kind === 'desktop' && settings.serversOnHome;
}
