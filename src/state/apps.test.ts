import { describe, expect, it } from 'vitest';
import { makeI18n } from '../i18n';
import type { Apps } from '../vpn/types';
import { appNote, appsText, chosenApps, markedApps, matchesApp, sortApps, toggleApp, workingApps } from './apps';

const APPS: Apps = { mode: 'except', except: ['ru.bank'], only: ['org.messenger'] };
const PHONE = [
  { id: 'org.messenger', name: 'Мессенджер' },
  { id: 'ru.bank', name: 'Банк' },
  { id: 'com.player', name: 'Player' },
  { id: 'ru.tree', name: 'Ёлка' },
];

describe('приложения', () => {
  it('у каждого режима свой список', () => {
    const next = toggleApp(APPS, 'com.player');
    expect(next.except).toEqual(['com.player', 'ru.bank']);
    expect(next.only).toEqual(['org.messenger']);
    expect(chosenApps({ ...next, mode: 'only' })).toEqual(['org.messenger']);
    // Отметили и сняли — выбор прежний, VPN не переподключается.
    expect(toggleApp(next, 'com.player')).toEqual(APPS);
  });

  it('удалённые приложения не считаются, но выбор их помнит', () => {
    const apps = { ...APPS, except: ['ru.bank', 'ru.gone'] };
    expect([...markedApps(apps, PHONE)]).toEqual(['ru.bank']);
    expect(toggleApp(apps, 'com.player').except).toEqual(['com.player', 'ru.bank', 'ru.gone']);
  });

  it('все отмеченные удалены — через VPN идут все', () => {
    const own = [{ id: 'D:\\Tool\\', name: 'Tool', missing: true }, { id: 'D:\\Game\\', name: 'Game' }];
    const only = (ids: string[]): Apps => ({ mode: 'only', except: [], only: ids });
    expect(workingApps(only(['D:\\Tool\\']), own)).toBe(0);
    expect(workingApps(only(['D:\\Game\\', 'D:\\Tool\\']), own)).toBe(2);
    expect(workingApps(only(['Gone_8wekyb3d8bbwe']), own)).toBe(0);
  });

  it('отмеченные — сверху, остальные по алфавиту', () => {
    expect(sortApps(PHONE, ['org.messenger'], 'ru').map((a) => a.name)).toEqual(['Мессенджер', 'Банк', 'Ёлка', 'Player']);
  });

  it('помощник стоит под приложением, которое его запустило', () => {
    const list = [
      { id: 'D:\\Java\\', name: 'Java', path: 'D:\\Java\\', from: 'Лаунчер' },
      { id: 'D:\\Launcher\\', name: 'Лаунчер' },
      { id: 'D:\\Steam\\', name: 'Steam', gamesApart: true },
      { id: 'D:\\Game\\', name: 'Игра', path: 'D:\\Game\\' },
      { id: 'ru.map', name: 'Мапа' },
    ];
    expect(sortApps(list, [], 'ru').map((a) => a.name)).toEqual(['Игра', 'Лаунчер', 'Java', 'Мапа', 'Steam']);
    expect(sortApps(list, ['D:\\Java\\'], 'ru')[0]?.name).toBe('Java');
    expect(list.filter((a) => matchesApp(a, 'лаунч')).map((a) => a.name)).toEqual(['Java', 'Лаунчер']);
    const ru = makeI18n('ru');
    expect(list.map((a) => appNote(a, ru))).toEqual(['Запускается из Лаунчер', undefined, 'Игры отмечаются отдельно', 'D:\\Game\\', undefined]);
    expect(appNote({ id: 'D:\\Java\\', name: 'Java', path: 'D:\\Java\\', missing: true }, ru)).toBe('Не найдено на компьютере');
  });

  it('ищет без учёта регистра и «ё»', () => {
    expect(PHONE.filter((a) => matchesApp(a, ' елк')).map((a) => a.id)).toEqual(['ru.tree']);
    expect(PHONE.filter((a) => matchesApp(a, ''))).toHaveLength(4);
  });

  it('говорит, сколько приложений без VPN', () => {
    const ru = makeI18n('ru');
    expect(appsText({ mode: 'only', count: 0 }, ru)).toBe('Все приложения через VPN');
    expect(appsText({ mode: 'except', count: 1 }, ru)).toBe('1 приложение без VPN');
    expect(appsText({ mode: 'except', count: 3 }, ru)).toBe('3 приложения без VPN');
    expect(appsText({ mode: 'only', count: 12 }, ru)).toBe('Через VPN только 12 приложений');
    expect(appsText({ mode: 'only', count: 1 }, makeI18n('en'))).toBe('Only 1 app uses the VPN');
  });
});
