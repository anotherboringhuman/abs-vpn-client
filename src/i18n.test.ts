import { describe, expect, it } from 'vitest';
import { detectLocale, translate, translatePlural } from './i18n';

describe('i18n', () => {
  it('выбирает язык системы, по умолчанию русский', () => {
    expect(detectLocale(['en-US', 'ru'])).toBe('en');
    expect(detectLocale(['ru-RU'])).toBe('ru');
    expect(detectLocale(['de-DE'])).toBe('ru');
    expect(detectLocale([])).toBe('ru');
  });

  it('подставляет параметры', () => {
    expect(translate('ru', 'app.version', { version: '1.2.3' })).toBe('ABS VPN · версия 1.2.3');
    expect(translate('en', 'app.version', { version: '1.2.3' })).toBe('ABS VPN · version 1.2.3');
  });

  it('склоняет числа', () => {
    expect(translatePlural('ru', 'home.subscription.daysLeft', 1)).toBe('Остался 1 день');
    expect(translatePlural('ru', 'home.subscription.daysLeft', 3)).toBe('Осталось 3 дня');
    expect(translatePlural('ru', 'home.subscription.daysLeft', 30)).toBe('Осталось 30 дней');
    expect(translatePlural('ru', 'home.subscription.daysLeft', 21)).toBe('Остался 21 день');
    expect(translatePlural('en', 'home.subscription.daysLeft', 1)).toBe('1 day left');
    expect(translatePlural('en', 'home.subscription.daysLeft', 5)).toBe('5 days left');
  });
});
