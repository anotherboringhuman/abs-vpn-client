// Даты, таймер и названия серверов для показа. Без React, под тестами.
import type { I18n, Locale } from '../i18n';
import type { Protocol, Server } from '../vpn/types';

const DAY = 24 * 60 * 60 * 1000;

/** «10 января 2027» / «January 10, 2027», без «г.»; withYear=false — «10 января». */
export function formatDate(ts: number, locale: Locale, withYear = true): string {
  const format = new Intl.DateTimeFormat(locale === 'ru' ? 'ru-RU' : 'en-US', {
    day: 'numeric',
    month: 'long',
    ...(withYear ? { year: 'numeric' } : {}),
  });
  return format
    .formatToParts(new Date(ts))
    .filter((p) => p.type !== 'literal' || !/г/.test(p.value))
    .map((p) => p.value)
    .join('')
    .trim();
}

/** Сколько целых дней осталось, с округлением вверх: 2,1 дня — «3 дня». */
export function daysLeft(expiresAt: number, now: number): number {
  return Math.max(0, Math.ceil((expiresAt - now) / DAY));
}

/** Таймер сессии чч:мм:сс. */
export function formatTimer(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${pad(Math.floor(total / 3600))}:${pad(Math.floor((total % 3600) / 60))}:${pad(total % 60)}`;
}

/** «только что», «12 мин назад», «3 ч назад», дата. */
export function formatAgo(ts: number, now: number, i18n: I18n): string {
  const minutes = Math.floor((now - ts) / 60_000);
  if (minutes < 1) return i18n.t('time.justNow');
  if (minutes < 60) return i18n.t('time.minutes', { n: minutes });
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return i18n.t('time.hours', { n: hours });
  return i18n.t('time.date', { date: formatDate(ts, i18n.locale, false) });
}

const PROTOCOLS: Record<Protocol, string> = {
  vless: 'VLESS',
  hysteria2: 'Hysteria 2',
  trojan: 'Trojan',
  shadowsocks: 'Shadowsocks',
  vmess: 'VMess',
};

export function protocolName(protocol: Protocol | null): string | null {
  return protocol ? PROTOCOLS[protocol] : null;
}

function countryName(code: string, locale: Locale, style: 'long' | 'short' = 'long'): string | undefined {
  try {
    return new Intl.DisplayNames([locale], { type: 'region', style }).of(code.toUpperCase());
  } catch {
    return undefined;
  }
}

export const norm = (s: string) => s.toLowerCase().replace(/ё/g, 'е');

/**
 * Название сервера на языке интерфейса. В подписке названия русские: в английском
 * интерфейсе русское название страны в начале заменяется английским, остальное остаётся
 * («Германия LTE» → «Germany LTE»). docs/subscription.md, «Название сервера», п. 4.
 */
export function serverName(server: Pick<Server, 'name' | 'country'>, locale: Locale): string {
  if (locale === 'ru' || !server.country) return server.name;
  const en = countryName(server.country, 'en');
  if (!en) return server.name;
  // «США» и «ОАЭ» в подписке короткие, а полное название длинное: проверяем оба.
  for (const ru of [countryName(server.country, 'ru'), countryName(server.country, 'ru', 'short')]) {
    if (!ru) continue;
    const rest = server.name.slice(ru.length);
    if (norm(server.name).startsWith(norm(ru)) && (rest === '' || /^\s/.test(rest))) return en + rest;
  }
  return server.name;
}

/** Поиск по названию на русском и английском и по протоколу, без учёта регистра и «ё». */
export function matchesQuery(server: Pick<Server, 'name' | 'country' | 'protocol'>, query: string): boolean {
  const q = norm(query).trim();
  if (!q) return true;
  const names = [server.name, serverName(server, 'en'), protocolName(server.protocol) ?? ''];
  if (server.country) names.push(countryName(server.country, 'ru') ?? '', countryName(server.country, 'en') ?? '');
  return names.some((n) => norm(n).includes(q));
}
