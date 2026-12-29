// Читаемость палитр: текст, рамки и кнопка не хуже порогов WCAG AA в обеих темах.
import { describe, expect, it } from 'vitest';
import { PALETTES } from '../state/appearance';
import palettes from './palettes.css?raw';
import tokens from './tokens.css?raw';

type Tokens = Record<string, string>;

function block(css: string, selector: string): Tokens {
  const start = css.indexOf(`${selector} {`);
  if (start < 0) return {};
  const body = css.slice(start, css.indexOf('}', start));
  return Object.fromEntries([...body.matchAll(/--([\w-]+): (#[0-9a-f]{6});/g)].map((m) => [m[1] ?? '', m[2] ?? '']));
}

function luminance(hex: string): number {
  const [r = 0, g = 0, b = 0] = [1, 3, 5].map((i) => {
    const v = parseInt(hex.slice(i, i + 2), 16) / 255;
    return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

const base: Record<'light' | 'dark', Tokens> = {
  light: block(tokens, ':root, [data-theme="light"]'),
  dark: block(tokens, '[data-theme="dark"]'),
};

/** Что на чём лежит и какой нужен контраст: 4.5 у текста, 3 у рамок и значков. */
const PAIRS: [string, string, number][] = [
  ['ink', 'surface', 7],
  ['ink', 'surface-3', 7],
  ['ink-2', 'surface', 4.5],
  ['ink-2', 'surface-3', 4.5],
  ['ink-3', 'surface', 4.5],
  ['ink-3', 'surface-2', 4.5],
  ['on-accent', 'accent', 4.5],
  ['on-accent', 'accent-hover', 4.5],
  ['accent', 'surface-2', 3],
  ['line-strong', 'surface', 3],
  ['line-strong', 'surface-2', 3],
  ['danger', 'surface', 4.5],
];

describe('палитры', () => {
  for (const palette of PALETTES) {
    for (const theme of ['light', 'dark'] as const) {
      it(`${palette}, ${theme}`, () => {
        const own = block(palettes, `[data-theme="${theme}"][data-palette="${palette}"]`);
        if (palette === 'classic') expect(own).toEqual({});
        else expect(Object.keys(own)).toHaveLength(13);
        // Опечатка в имени токена ничего бы не поменяла на экране.
        for (const name of Object.keys(own)) expect(base[theme]).toHaveProperty(name);
        const all = { ...base[theme], ...own };
        for (const [front, back, need] of PAIRS) {
          expect(contrast(all[front] ?? '', all[back] ?? ''), `${front} на ${back}`).toBeGreaterThanOrEqual(need);
        }
      });
    }
  }
});
