import { describe, expect, it } from 'vitest';
import { makeI18n } from '../i18n';
import type { Apps } from '../vpn/types';
import { appNote, markedApps, matchesApp, sortApps, workingApps } from './apps';
import { toggle } from './choice';

const APPS: Apps = { mode: 'except', except: ['ru.bank'], only: ['org.messenger'], places: {} };
const PHONE = [
  { id: 'org.messenger', name: 'Мессенджер' },
  { id: 'ru.bank', name: 'Банк' },
  { id: 'com.player', name: 'Player' },
  { id: 'ru.tree', name: 'Ёлка' },
];

describe('приложения', () => {
  it('удалённые приложения не считаются, но выбор их помнит', () => {
    const apps = { ...APPS, except: ['ru.bank', 'ru.gone'] };
    expect([...markedApps(apps, PHONE)]).toEqual(['ru.bank']);
    expect(toggle(apps, 'com.player').except).toEqual(['com.player', 'ru.bank', 'ru.gone']);
  });

  it('все отмеченные удалены — через VPN идут все', () => {
    const own = [{ id: 'D:\\Tool\\', name: 'Tool', missing: true }, { id: 'D:\\Game\\', name: 'Game' }];
    const only = (ids: string[]): Apps => ({ mode: 'only', except: [], only: ids, places: { 'D:\\Game\\': 'pl' } });
    expect(workingApps(only(['D:\\Tool\\']), own).count).toBe(0);
    expect(workingApps(only(['D:\\Game\\', 'D:\\Tool\\']), own)).toEqual({ mode: 'only', count: 2, placed: 1 });
    expect(workingApps(only(['Gone_8wekyb3d8bbwe']), own).count).toBe(0);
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

});
