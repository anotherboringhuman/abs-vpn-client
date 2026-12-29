// Выбор палитры: плитки с образцом. Образец берёт цвета сам: на нём те же data-theme и data-palette,
// что и на странице (src/design/palettes.css).
import type { ReactElement } from 'react';
import { useI18n } from '../i18n';
import { PALETTES } from '../state/appearance';
import type { Palette } from '../vpn/types';
import { radioKeys } from './Controls';
import { cx } from './cx';
import { Icon } from './Icon';

export interface PalettePickerProps {
  value: Palette;
  /** Какой вид показать на образцах: тот, что сейчас на экране. */
  theme: 'light' | 'dark';
  label: string;
  onChange: (value: Palette) => void;
}

export function PalettePicker({ value, theme, label, onChange }: PalettePickerProps): ReactElement {
  const { t } = useI18n();
  const options = PALETTES.map((p) => ({ value: p }));
  return (
    <div className="abs-palettes" role="radiogroup" aria-label={label} onKeyDown={radioKeys(options, value, onChange)}>
      {PALETTES.map((p) => {
        const on = p === value;
        return (
          <button key={p} type="button" role="radio" aria-checked={on} tabIndex={on ? 0 : -1} className={cx('abs-palette', on && 'is-on')} onClick={() => { onChange(p); }}>
            <span className="abs-palette__view" data-theme={theme} data-palette={p} aria-hidden="true">
              <span className="abs-palette__dot" />
              <span className="abs-palette__card" />
            </span>
            <span className="abs-palette__name body-strong">
              {t(`appearance.palette.${p}`)}
              {on ? <Icon name="check" size={18} strokeWidth={2.25} /> : null}
            </span>
          </button>
        );
      })}
    </div>
  );
}
