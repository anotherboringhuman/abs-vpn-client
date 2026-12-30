// Сервисы экрана «Сайты»: названия, группы и значки из config/services.json. Домены сервисов знает
// только Rust (crates/abs-core/data/services.txt). Свой сайт человека — домен: в нём всегда есть точка,
// а в id сервиса её нет.
import raw from '../../config/services.json';
import type { Locale } from '../i18n';
import { norm } from './format';

export interface Service {
  id: string;
  ru: string;
  en?: string;
  /** Как ещё ищут: «ютуб». */
  words?: string;
  /** Сервисы внутри этого, которые отмечаются своими строками. */
  apart?: string[];
}

export interface ServiceGroup {
  id: string;
  ru: string;
  en: string;
  services: Service[];
}

export const serviceGroups: readonly ServiceGroup[] = raw.groups;
const services = new Map(serviceGroups.flatMap((g) => g.services).map((s) => [s.id, s]));

const ICONS = import.meta.glob<string>('../../assets/services/*.svg', { eager: true, query: '?url', import: 'default' });

export function serviceIcon(id: string): string | undefined {
  return ICONS[`../../assets/services/${id}.svg`];
}

export function isOwnSite(id: string): boolean {
  return id.includes('.');
}

/** Есть ли такой сервис. Свой сайт есть всегда. */
export function isKnownSite(id: string): boolean {
  return isOwnSite(id) || services.has(id);
}

/** Punycode (RFC 3492): `80aswg` → «пример». Не разобрали — `null`. */
function decodeLabel(text: string): string | null {
  const [base, tMin, tMax, skew, damp] = [36, 1, 26, 38, 700];
  const split = text.lastIndexOf('-');
  const out = Array.from(split > 0 ? text.slice(0, split) : '');
  let [n, i, bias] = [128, 0, 72];
  for (let at = split > 0 ? split + 1 : 0; at < text.length; ) {
    const before = i;
    for (let w = 1, k = base; ; k += base) {
      const code = text.charCodeAt(at++);
      const digit = code >= 97 && code <= 122 ? code - 97 : code >= 48 && code <= 57 ? code - 22 : base;
      if (digit >= base) return null;
      i += digit * w;
      const t = Math.min(Math.max(k - bias, tMin), tMax);
      if (digit < t) break;
      w *= base - t;
    }
    const size = out.length + 1;
    let delta = Math.floor((i - before) / (before === 0 ? damp : 2));
    delta += Math.floor(delta / size);
    let k = 0;
    for (; delta > ((base - tMin) * tMax) / 2; k += base) delta = Math.floor(delta / (base - tMin));
    bias = k + Math.floor(((base - tMin + 1) * delta) / (delta + skew));
    n += Math.floor(i / size);
    i %= size;
    if (n > 0x10ffff) return null;
    out.splice(i++, 0, String.fromCodePoint(n));
  }
  return out.join('');
}

/** Домен для показа: `xn--80aswg.xn--p1ai` → «сайт.рф». Хранится он латиницей. */
export function shownDomain(domain: string): string {
  return domain
    .split('.')
    .map((label) => (label.startsWith('xn--') ? (decodeLabel(label.slice(4)) ?? label) : label))
    .join('.');
}

export function siteName(id: string, locale: Locale): string {
  const service = services.get(id);
  return service ? (locale === 'en' ? (service.en ?? service.ru) : service.ru) : shownDomain(id);
}

/** Названия сервисов, которые отмечаются отдельно от этого: «YouTube, Gemini». */
export function apartNames(id: string, locale: Locale): string {
  return (services.get(id)?.apart ?? []).map((other) => siteName(other, locale)).join(', ');
}

/** Поиск по названию на обоих языках, по другим написаниям и по домену. */
export function matchesSite(id: string, query: string): boolean {
  const q = norm(query).trim();
  const service = services.get(id);
  const names = service ? [service.ru, service.en ?? '', service.words ?? ''] : [id, shownDomain(id)];
  return names.some((name) => norm(name).includes(q));
}
