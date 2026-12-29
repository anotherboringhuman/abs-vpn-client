// Что показать в списке серверов: категории, скрытые в «Внешнем виде», и порядок по задержке.
// Без React, под тестами. Правила — docs/product.md, «Внешний вид».
import { config } from '../config';
import type { Locale } from '../i18n';
import type { Latency, Section, Server, Snapshot } from '../vpn/types';

type List = Pick<Snapshot['list'], 'best' | 'sections'>;

/** Категории, которых нет среди секций подписки. */
export const BEST = 'best';
export const LTE = 'lte';

/** То, что скрывают одним переключателем. `id` хранится в настройках (`hiddenServers`). */
export interface Category {
  id: string;
  title: string;
}

export interface Group {
  key: string;
  title: string;
  servers: Server[];
}

export function sectionTitle(section: Section, locale: Locale): string {
  const known = [...config.sections, ...config.subsections].find((s) => s.id === section.known);
  return known?.[locale] ?? (section.title || config.defaultSection[locale]);
}

const lte = new RegExp(config.lte.match, 'iu');

/** У сервера одна категория: LTE — где бы он ни стоял, остальные — по своей секции. */
function categoryOf(server: Server, section: Section): string {
  return lte.test(server.name) ? LTE : section.id;
}

/** Категории по порядку. Секция, где одни LTE, отдельной строкой не идёт: её скрывает «LTE». */
export function categories(list: List, locale: Locale): Category[] {
  const out: Category[] = [];
  if (list.best) out.push({ id: BEST, title: config.bestLocation[locale] });
  if (list.sections.some((s) => s.servers.some((server) => categoryOf(server, s) === LTE))) out.push({ id: LTE, title: config.lte[locale] });
  for (const section of list.sections) {
    if (section.servers.some((server) => categoryOf(server, section) !== LTE)) out.push({ id: section.id, title: sectionTitle(section, locale) });
  }
  return out;
}

export function showsBest(list: List, hidden: readonly string[]): boolean {
  return list.best !== null && !hidden.includes(BEST);
}

/** Видна ли строка в списке; `null` — «Лучшая локация». Выбранный сервер мог оказаться скрытым. */
export function isShown(list: List, hidden: readonly string[], sorted: boolean, id: string | null): boolean {
  if (id === null) return showsBest(list, hidden);
  return serverGroups(list, hidden, 'ru', sorted ? {} : null).some((g) => g.servers.some((s) => s.id === id));
}

/** Секции без скрытых серверов. Секция, где показывать нечего, пропадает вместе с заголовком. */
export function shownSections(list: List, hidden: readonly string[]): Section[] {
  return list.sections
    .map((section) => ({ ...section, servers: section.servers.filter((server) => !hidden.includes(categoryOf(server, section))) }))
    .filter((section) => section.servers.length > 0);
}

/** Задержка для сортировки: `Infinity` — не отвечает. Чего ещё не знаем, того здесь нет. */
export type Pings = Readonly<Record<string, number>>;

export function pingsOf(latency: Readonly<Record<string, Latency>>): Pings {
  const out: Record<string, number> = {};
  for (const [id, l] of Object.entries(latency)) {
    if (l.state === 'ok') out[id] = l.ms;
    if (l.state === 'down') out[id] = Infinity;
  }
  return out;
}

/** Быстрые сверху, за ними непроверенные в порядке подписки, недоступные внизу. */
function byPing(servers: Server[], pings: Pings): Server[] {
  // Непроверенный — медленнее любого ответившего, но лучше недоступного.
  const key = (s: Server) => pings[s.id] ?? Number.MAX_VALUE;
  // Сортировка устойчивая: равные остаются по порядку. Infinity - Infinity — не число, поэтому сравниваем.
  return [...servers].sort((a, b) => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0));
}

/**
 * Группы на экране. `pings` — сортировать по задержке: одна группа вместо секций, а автолокации LTE
 * убраны, если серверы этой страны стоят в списке и по отдельности.
 */
export function serverGroups(list: List, hidden: readonly string[], locale: Locale, pings: Pings | null): Group[] {
  const sections = shownSections(list, hidden);
  if (!pings) return sections.map((s) => ({ key: s.id, title: sectionTitle(s, locale), servers: s.servers }));
  const all = sections.flatMap((s) => s.servers);
  const single = new Set(all.filter((s) => lte.test(s.name) && !s.balancer).map((s) => s.country));
  const servers = all.filter((s) => !(lte.test(s.name) && s.balancer && single.has(s.country)));
  return servers.length ? [{ key: 'all', title: config.defaultSection[locale], servers: byPing(servers, pings) }] : [];
}
