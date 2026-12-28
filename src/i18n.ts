// Тексты интерфейса. Все строки — в src/locales/*.json, в коде только ключи.
import { createContext, useContext } from 'react';
import ru from './locales/ru.json';
import en from './locales/en.json';

export type Locale = 'ru' | 'en';
type Messages = typeof ru;

// Ключи в en.json те же, что в ru.json: это проверяет npm run check.
const messages: Record<Locale, Messages> = { ru, en };

/** Ключи вида `home.status.on`. */
type Path<T> = {
  [K in keyof T & string]: T[K] extends string ? K : `${K}.${Path<T[K]>}`;
}[keyof T & string];
export type MessageKey = Path<Messages>;

/** Ключи с формами множественного числа: объект с полями one, few, many, other. */
type PluralPath<T> = {
  [K in keyof T & string]: T[K] extends string
    ? never
    : T[K] extends { one: string; few: string; many: string; other: string }
      ? K
      : `${K}.${PluralPath<T[K]>}`;
}[keyof T & string];
export type PluralKey = PluralPath<Messages>;

export type Params = Record<string, string | number>;

export function detectLocale(languages: readonly string[]): Locale {
  for (const lang of languages) {
    const code = lang.toLowerCase().slice(0, 2);
    if (code === 'ru' || code === 'en') return code;
  }
  return 'ru';
}

function lookup(locale: Locale, key: string): string | undefined {
  let node: unknown = messages[locale];
  for (const part of key.split('.')) {
    node = typeof node === 'object' && node !== null ? (node as Record<string, unknown>)[part] : undefined;
  }
  return typeof node === 'string' ? node : undefined;
}

function fill(text: string, params: Params): string {
  return text.replace(/\{(\w+)\}/g, (match, name: string) => {
    const value = params[name];
    return value === undefined ? match : String(value);
  });
}

export function translate(locale: Locale, key: MessageKey, params: Params = {}): string {
  return fill(lookup(locale, key) ?? key, params);
}

/** «1 день», «2 дня», «5 дней». Число подставляется в `{n}`. */
export function translatePlural(locale: Locale, key: PluralKey, n: number, params: Params = {}): string {
  const form = new Intl.PluralRules(locale).select(n);
  const text = lookup(locale, `${key}.${form}`) ?? lookup(locale, `${key}.other`) ?? key;
  return fill(text, { n, ...params });
}

export interface I18n {
  locale: Locale;
  t: (key: MessageKey, params?: Params) => string;
  tp: (key: PluralKey, n: number, params?: Params) => string;
}

export function makeI18n(locale: Locale): I18n {
  return {
    locale,
    t: (key, params) => translate(locale, key, params),
    tp: (key, n, params) => translatePlural(locale, key, n, params),
  };
}

export const I18nContext = createContext<I18n>(makeI18n('ru'));

export function useI18n(): I18n {
  return useContext(I18nContext);
}
