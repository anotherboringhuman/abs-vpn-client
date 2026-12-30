import { describe, expect, it } from 'vitest';
import { makeI18n } from '../i18n';
import type { Choice } from '../vpn/types';
import { chosen, livePlaces, NO_CHOICE, pastVpn, placedNow, setPlace, splitOf, splitText, toggle, usedPlaces } from './choice';

const CHOICE: Choice = { mode: 'except', except: ['ru.bank'], only: ['org.messenger'], places: {} };

describe('выбор приложений и сайтов', () => {
  it('у каждого режима свой список', () => {
    const next = toggle(CHOICE, 'com.player');
    expect(next.except).toEqual(['com.player', 'ru.bank']);
    expect(next.only).toEqual(['org.messenger']);
    expect(chosen({ ...next, mode: 'only' })).toEqual(['org.messenger']);
    // Отметили и сняли — выбор прежний, VPN не переподключается.
    expect(toggle(next, 'com.player')).toEqual(CHOICE);
  });

  it('локация уходит вместе с последней отметкой', () => {
    const placed = setPlace(toggle(CHOICE, 'com.player'), 'com.player', 'pl');
    expect(placed.places).toEqual({ 'com.player': 'pl' });
    expect(toggle(placed, 'com.player')).toEqual(CHOICE);
    // Во втором режиме приложение ещё отмечено: там локация нужна.
    const both = { ...placed, only: ['com.player'] };
    expect(toggle(both, 'com.player').places).toEqual({ 'com.player': 'pl' });
    expect(setPlace(placed, 'com.player', null).places).toEqual({});
  });

  it('занятые локации — только у отмеченных сейчас', () => {
    const apps: Choice = { mode: 'only', except: ['a'], only: ['b'], places: { a: 'pl', b: 'de' } };
    const sites: Choice = { mode: 'except', except: ['youtube', 'x.com', 'ozon'], only: [], places: { youtube: 'de', 'x.com': 'best' } };
    expect([...usedPlaces(apps, sites)].sort()).toEqual(['best', 'de']);
  });

  it('своя локация — это VPN, а не «без VPN»', () => {
    const ru = makeI18n('ru');
    const text = (mode: Choice['mode'], count: number, placed: number) => splitText('apps', { mode, count, placed }, ru);
    expect(text('except', 0, 0)).toBe('Все приложения через VPN');
    expect(text('except', 1, 0)).toBe('1 приложение без VPN');
    expect(text('except', 5, 2)).toBe('3 приложения без VPN');
    expect(text('except', 2, 2)).toBe('2 приложения через свою локацию');
    expect(text('only', 5, 2)).toBe('Через VPN только 5 приложений');
    expect(splitText('sites', splitOf({ ...CHOICE, except: ['ozon', 'youtube'] }), ru)).toBe('2 сайта без VPN');
    expect(splitText('sites', { mode: 'only', count: 1, placed: 0 }, makeI18n('en'))).toBe('Only 1 site through the VPN');

    expect([pastVpn(null), pastVpn({ mode: 'only', count: 0, placed: 0 }), pastVpn({ mode: 'except', count: 2, placed: 2 })]).toEqual([false, false, false]);
    expect([pastVpn({ mode: 'except', count: 2, placed: 1 }), pastVpn({ mode: 'only', count: 1, placed: 1 })]).toEqual([true, true]);
  });

  it('туннель берёт не больше восьми локаций, и только те, что есть в подписке', () => {
    const ids = Array.from({ length: 10 }, (_, i) => `s${i}`);
    const all = { ...NO_CHOICE, except: ids, places: Object.fromEntries(ids.map((id) => [id, id])) };
    const known = new Set([...ids.slice(1), 'best']);
    const live = livePlaces(known, all, NO_CHOICE);
    expect([...live]).toEqual(ids.slice(1, 9));
    expect(placedNow(all, live)).toBe(8);
    expect(placedNow(all, live, ['s1', 's9'])).toBe(1);
    // Локации другого режима туннелю не нужны.
    expect(livePlaces(known, { ...all, mode: 'only' }).size).toBe(0);
  });
});
