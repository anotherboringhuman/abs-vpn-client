import { generateKeyPairSync } from 'node:crypto';
import { describe, expect, it } from 'vitest';
import { changeHosts, isFolder, isHost, open, publicKeyOf, seal } from './lib-notice.mjs';

describe('подписанный файл app.json', () => {
  const { privateKey } = generateKeyPairSync('ed25519');
  const key = publicKeyOf(privateKey);

  it('открывается своим ключом и только им', () => {
    const text = seal({ seq: 1 }, privateKey);
    expect(open(text, key)).toEqual({ seq: 1 });
    expect(open(text, publicKeyOf(generateKeyPairSync('ed25519').privateKey))).toBeNull();
    const { data } = JSON.parse(seal({ seq: 2 }, privateKey));
    expect(open(JSON.stringify({ ...JSON.parse(text), data }), key)).toBeNull();
    expect(open('<!doctype html>', key)).toBeNull();
  });

  it('прежние домены остаются в списке старых', () => {
    const first = changeHosts({ subscriptionHosts: ['a.example'], oldSubscriptionHosts: [] }, ['b.example']);
    expect(first).toEqual({ subscriptionHosts: ['b.example'], oldSubscriptionHosts: ['a.example'] });
    // Вернулись на прежний домен: он снова действующий и больше не старый.
    expect(changeHosts(first, ['a.example'])).toEqual({ subscriptionHosts: ['a.example'], oldSubscriptionHosts: ['b.example'] });
  });
});

// То же проверяет приложение: crates/abs-core/src/notice.rs. Лишнее оно не примет вместе со всем файлом.
describe('адреса в app.json', () => {
  it('домен — только имя', () => {
    expect(['a.example', 'x-1.a.example'].every(isHost)).toBe(true);
    expect(['', 'a', 'A.example', '1.2.3.4', 'a.example/', 'a.example:1', 'https://a.example', 'a b.example'].some(isHost)).toBe(false);
  });

  it('адрес скачивания — папка на https', () => {
    expect(['https://a.example/', 'https://a.example/app/'].every(isFolder)).toBe(true);
    const bad = ['http://a.example/', 'https://a.example', 'https://a.example/app', 'https://1.2.3.4/app/', 'https://a.example/x/../y/', 'https://u:p@a.example/', 'https://a.example/?a/', 'https://[::1]/'];
    expect(bad.filter(isFolder)).toEqual([]);
  });
});
