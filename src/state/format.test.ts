import { describe, expect, it } from 'vitest';
import { makeI18n } from '../i18n';
import { daysLeft, formatAgo, formatDate, formatTimer, matchesQuery, protocolName, serverName } from './format';

const DAY = 24 * 60 * 60 * 1000;

describe('format', () => {
  it('пишет дату без «г.»', () => {
    const ts = new Date(2027, 0, 10, 12).getTime();
    expect(formatDate(ts, 'ru')).toBe('10 января 2027');
    expect(formatDate(ts, 'ru', false)).toBe('10 января');
    expect(formatDate(ts, 'en')).toBe('January 10, 2027');
  });

  it('считает дни с округлением вверх', () => {
    expect(daysLeft(30 * DAY - 60_000, 0)).toBe(30);
    expect(daysLeft(2.1 * DAY, 0)).toBe(3);
    expect(daysLeft(-DAY, 0)).toBe(0);
  });

  it('рисует таймер чч:мм:сс', () => {
    expect(formatTimer(0)).toBe('00:00:00');
    expect(formatTimer((12 * 60 + 47) * 1000)).toBe('00:12:47');
    expect(formatTimer((26 * 3600 + 5) * 1000)).toBe('26:00:05');
  });

  it('пишет, когда обновлена подписка', () => {
    const ru = makeI18n('ru');
    expect(formatAgo(0, 30_000, ru)).toBe('только что');
    expect(formatAgo(0, 12 * 60_000, ru)).toBe('12 мин назад');
    expect(formatAgo(0, 3 * 3600_000, ru)).toBe('3 ч назад');
    expect(formatAgo(0, 12 * 60_000, makeI18n('en'))).toBe('12 min ago');
  });

  it('называет протоколы', () => {
    expect(protocolName('hysteria2')).toBe('Hysteria 2');
    expect(protocolName(null)).toBeNull();
  });

  it('переводит страну в начале названия, остальное оставляет', () => {
    expect(serverName({ name: 'Германия LTE', country: 'de' }, 'en')).toBe('Germany LTE');
    expect(serverName({ name: 'Польша 2', country: 'pl' }, 'en')).toBe('Poland 2');
    expect(serverName({ name: 'США', country: 'us' }, 'en')).toBe('United States');
    expect(serverName({ name: 'Германия LTE', country: 'de' }, 'ru')).toBe('Германия LTE');
    // Чужое название не трогаем, даже если флаг есть.
    expect(serverName({ name: 'Резерв', country: 'de' }, 'en')).toBe('Резерв');
    expect(serverName({ name: 'Германияшка', country: 'de' }, 'en')).toBe('Германияшка');
  });

  it('ищет по-русски и по-английски', () => {
    const de = { name: 'Германия LTE', country: 'de', protocol: 'hysteria2' as const };
    expect(matchesQuery(de, 'герм')).toBe(true);
    expect(matchesQuery(de, 'Germ')).toBe(true);
    expect(matchesQuery(de, 'lte')).toBe(true);
    // Слова «Hysteria» в названии больше нет, а искать по нему привыкли.
    expect(matchesQuery(de, 'hyst')).toBe(true);
    expect(matchesQuery(de, 'франц')).toBe(false);
    expect(matchesQuery({ name: 'Объединённые', country: null, protocol: null }, 'объединен')).toBe(true);
    expect(matchesQuery(de, '  ')).toBe(true);
  });
});
