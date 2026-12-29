import { describe, expect, it } from 'vitest';
import { mockList } from '../vpn/mock-data';
import { categories, isShown, pingsOf, serverGroups, shownSections, showsBest } from './servers';

// Набор «long» повторяет секции настоящей подписки.
const list = mockList('long');
const names = (hidden: string[]) => shownSections(list, hidden).map((s) => s.id);

describe('категории серверов', () => {
  it('LTE — одна категория, где бы серверы ни стояли', () => {
    expect(categories(list, 'ru').map((c) => c.title)).toEqual(['Лучшая локация', 'LTE', 'Быстрые локации', 'Hysteria', 'Резервные локации', 'Прочие локации']);
    expect(categories(list, 'en').map((c) => c.title)[3]).toBe('Hysteria');
  });

  it('скрывает категорию вместе с заголовком', () => {
    expect(names([])).toEqual(['all', 'fast', 'hysteria', 'mobile', 'backup', 'other']);
    // Обе секции, где только LTE, пропали целиком.
    expect(names(['lte'])).toEqual(['fast', 'hysteria', 'backup', 'other']);
    expect(names(['hysteria', 'other'])).toEqual(['all', 'fast', 'mobile', 'backup']);
    expect(showsBest(list, [])).toBe(true);
    expect(showsBest(list, ['best'])).toBe(false);
    expect(isShown(list, ['best'], false, null)).toBe(false);
    expect(isShown(list, ['lte'], false, 'de-0')).toBe(false);
    // Автолокация LTE не скрыта, но в сортировке её заменяют отдельные серверы.
    expect(isShown(list, [], false, 'de-0')).toBe(true);
    expect(isShown(list, [], true, 'de-0')).toBe(false);
    // Категории уже нет в подписке: ничего не ломается.
    expect(names(['g0123'])).toHaveLength(6);
  });

  it('LTE в общей секции скрывается отдельно от остальных', () => {
    const mixed = mockList('extended');
    expect(categories(mixed, 'ru').map((c) => c.id)).toEqual(['best', 'lte', 'section-0', 'section-2']);
    const left = shownSections(mixed, ['section-0', 'section-2']);
    expect(left.flatMap((s) => s.servers.map((server) => server.name))).toEqual(['Германия LTE', 'Финляндия LTE']);
  });
});

describe('сортировка по задержке', () => {
  it('одна группа: быстрые, непроверенные, недоступные', () => {
    const { sections, best } = mockList('design');
    const pings = pingsOf({ de: { state: 'ok', ms: 50 }, fi: { state: 'ok', ms: 20 }, nl: { state: 'down' }, pl: { state: 'checking' }, se: { state: 'down' } });
    const groups = serverGroups({ best, sections }, [], 'ru', pings);
    expect(groups).toHaveLength(1);
    expect(groups[0]?.title).toBe('Все локации');
    expect(groups[0]?.servers.map((s) => s.id)).toEqual(['fi', 'de', 'pl', 'fr', 'gb', 'tr', 'kz', 'us', 'nl', 'se']);
  });

  it('убирает автолокации LTE, но не те, которым нет замены', () => {
    const lteNames = (l: typeof list) => serverGroups(l, [], 'ru', {}).flatMap((g) => g.servers).map((s) => s.name).filter((n) => n.includes('LTE'));
    expect(lteNames(list)).toContain('LTE №1 | Германия');
    expect(lteNames(list)).not.toContain('Германия LTE');
    const alone = { ...list, sections: list.sections.filter((s) => s.id !== 'mobile') };
    expect(lteNames(alone)).toContain('Германия LTE');
  });

  it('скрытые категории скрыты и здесь', () => {
    const shown = serverGroups(list, ['lte', 'fast', 'backup', 'other'], 'ru', {}).flatMap((g) => g.servers);
    expect(shown.every((s) => s.protocol === 'hysteria2')).toBe(true);
    expect(serverGroups(list, ['all', 'lte', 'fast', 'hysteria', 'backup', 'other'], 'ru', {})).toEqual([]);
  });
});
