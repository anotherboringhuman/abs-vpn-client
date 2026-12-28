import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createMockClient, maskKey, mockCheckKey } from './mock';
import { mockList } from './mock-data';

describe('заглушка VpnClient', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('прячет ключ', () => {
    expect(maskKey('https://page2.anotherboring.top/7Kp2xQ9mLr4a8f3')).toBe('https://page2.…/7Kp2••••a8f3');
    expect(maskKey('мусор')).toBe('••••');
  });

  it('принимает только ключи своего домена', () => {
    expect(mockCheckKey('https://page2.anotherboring.top/abcdef12345')).toBeNull();
    expect(mockCheckKey('https://evil.example/abcdef12345')).toBe('invalid');
    expect(mockCheckKey('vless://uuid@host:443')).toBe('invalid');
    expect(mockCheckKey('http://page2.anotherboring.top/abcdef12345')).toBe('invalid');
    expect(mockCheckKey('https://page2.anotherboring.top/404404')).toBe('notFound');
  });

  it('набор «как в макете» повторяет design/static', () => {
    const list = mockList('design');
    expect(list.sections).toHaveLength(1);
    expect(list.sections[0]?.servers.map((s) => s.country)).toEqual(['nl', 'de', 'fi', 'pl', 'se', 'fr', 'gb', 'tr', 'kz', 'us']);
    expect(list.pings.best).toBe(31);
  });

  it('подключается с задержкой, отмена возвращает в off', () => {
    const client = createMockClient({ connectDelay: 1000 });
    client.dev.setScenario({ hasKey: true, connect: 'ok', list: 'design' });
    client.disconnect();
    client.connect();
    expect(client.getSnapshot().connection.state).toBe('connecting');
    vi.advanceTimersByTime(1000);
    expect(client.getSnapshot().connection.state).toBe('on');
    expect(client.getSnapshot().connection.since).not.toBeNull();
    client.disconnect();
    expect(client.getSnapshot().connection).toEqual({ state: 'off', since: null, error: null });
  });

  it('ошибка подключения приходит вместе с off', () => {
    const client = createMockClient({ connectDelay: 500 });
    client.dev.setScenario({ hasKey: true, connect: 'offline', list: 'design' });
    client.disconnect();
    client.connect();
    vi.advanceTimersByTime(500);
    expect(client.getSnapshot().connection).toEqual({ state: 'off', since: null, error: 'offline' });
  });

  it('недоступный сервер выбрать можно, подключение говорит «сервер не отвечает»', () => {
    const client = createMockClient({ connectDelay: 500 });
    client.dev.setScenario({ hasKey: true, connect: 'ok', list: 'extended' });
    client.disconnect();
    vi.advanceTimersByTime(10_000);
    expect(client.getSnapshot().latency.nl2).toEqual({ state: 'down' });
    client.select('nl2');
    client.connect();
    vi.advanceTimersByTime(500);
    expect(client.getSnapshot().connection.error).toBe('serverDown');
  });

  it('Kill Switch держит блокировку, пока её не снимут', () => {
    const client = createMockClient({ connectDelay: 100 });
    client.dev.setScenario({ hasKey: true, connect: 'ok', list: 'design' });
    client.disconnect();
    client.connect();
    vi.advanceTimersByTime(100);
    client.dev.dropConnection('blocked');
    expect(client.getSnapshot().connection.error).toBe('blocked');
    client.releaseBlock();
    expect(client.getSnapshot().connection.state).toBe('off');
  });

  it('после входа в сеть VPN включается сам', () => {
    const client = createMockClient({ connectDelay: 100 });
    client.dev.setScenario({ hasKey: true, connect: 'ok', list: 'design' });
    client.disconnect();
    client.connect();
    vi.advanceTimersByTime(100);
    client.dev.dropConnection('portal');
    expect(client.getSnapshot().connection).toMatchObject({ state: 'connecting', error: 'portal' });
    client.signIn();
    vi.advanceTimersByTime(100);
    expect(client.getSnapshot().connection).toMatchObject({ state: 'on', error: null });
  });
});
