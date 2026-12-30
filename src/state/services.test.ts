import { describe, expect, it } from 'vitest';
import { mockSiteDomain } from '../vpn/mock';
import { apartNames, isKnownSite, isOwnSite, matchesSite, serviceGroups, serviceIcon, shownDomain, siteName } from './services';

const all = serviceGroups.flatMap((g) => g.services);

describe('сервисы', () => {
  it('у каждого есть значок, а id не спутать с доменом', () => {
    expect(all.length).toBeGreaterThan(80);
    expect(new Set(all.map((s) => s.id)).size).toBe(all.length);
    expect(all.filter((s) => !serviceIcon(s.id)).map((s) => s.id)).toEqual([]);
    expect(all.filter((s) => isOwnSite(s.id))).toEqual([]);
    expect([isKnownSite('youtube'), isKnownSite('example.com'), isKnownSite('gone')]).toEqual([true, true, false]);
  });

  it('названия на обоих языках', () => {
    expect([siteName('yandex', 'ru'), siteName('yandex', 'en'), siteName('youtube', 'en')]).toEqual(['Яндекс', 'Yandex', 'YouTube']);
    expect(apartNames('google', 'ru')).toBe('YouTube, Gemini');
    expect(apartNames('youtube', 'ru')).toBe('');
  });

  it('находит по-русски, по-английски и по своему домену', () => {
    const found = (q: string) => all.filter((s) => matchesSite(s.id, q)).map((s) => s.id);
    expect(found('ютуб')).toEqual(['youtube']);
    expect(found(' GOSUSL')).toEqual(['gosuslugi']);
    expect(found('')).toHaveLength(all.length);
    expect([matchesSite('xn--e1afmkfd.xn--p1ai', 'пример'), matchesSite('example.com', 'exam'), matchesSite('example.com', 'ютуб')]).toEqual([true, true, false]);
  });

  it('русский домен показывает по-русски', () => {
    expect(shownDomain('xn--e1afmkfd.xn--p1ai')).toBe('пример.рф');
    expect(shownDomain('www.xn--bcher-kva.example')).toBe('www.bücher.example');
    expect(shownDomain('example.com')).toBe('example.com');
    // Испорченное остаётся как есть.
    expect(shownDomain('xn--9.com')).toBe('xn--9.com');
    for (const name of ['почта.рф', 'президент.рф', 'münchen.de', '例え.jp', 'ёжик-в-тумане.рф']) expect(shownDomain(new URL(`https://${name}`).hostname)).toBe(name);
  });

  it('заглушка понимает ссылку так же, как приложение', () => {
    expect(['https://www.example.com/a?b', 'пример.рф', ' Mail.Example.com:8080 ', 'слово', '1.2.3.4', ''].map(mockSiteDomain)).toEqual(['example.com', 'xn--e1afmkfd.xn--p1ai', 'mail.example.com', null, null, null]);
  });
});
