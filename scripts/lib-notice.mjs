// Подписанный файл app.json: домены подписки и последняя версия. Читает его приложение,
// crates/abs-core/src/notice.rs: формат там и здесь один.
import { createPublicKey, sign, verify } from 'node:crypto';

/** Подписывается эта строка и сами данные. */
const CONTEXT = Buffer.from('abs-vpn-notice-v1\n');

/** Открытый ключ Ed25519 для config/app.json → updates.publicKey: 32 байта в base64. */
export function publicKeyOf(privateKey) {
  const { x } = createPublicKey(privateKey).export({ format: 'jwk' });
  return Buffer.from(x, 'base64url').toString('base64');
}

export function seal(content, privateKey) {
  const data = Buffer.from(JSON.stringify(content));
  const sig = sign(null, Buffer.concat([CONTEXT, data]), privateKey);
  return `${JSON.stringify({ data: data.toString('base64'), sig: sig.toString('base64') })}\n`;
}

/** Содержимое файла или null, если это не наш файл. */
export function open(text, publicKey) {
  try {
    const envelope = JSON.parse(text);
    const data = Buffer.from(envelope.data, 'base64');
    const key = createPublicKey({
      key: { kty: 'OKP', crv: 'Ed25519', x: Buffer.from(publicKey, 'base64').toString('base64url') },
      format: 'jwk',
    });
    if (!verify(null, Buffer.concat([CONTEXT, data]), key, Buffer.from(envelope.sig, 'base64'))) return null;
    return JSON.parse(data.toString('utf8'));
  } catch {
    return null;
  }
}

/** Те же проверки, что в приложении (notice.rs, is_host и is_folder): лишнего оно не примет. */
export function isHost(host) {
  try {
    return /^[a-z0-9.-]+$/.test(host) && host.includes('.') && !/\.\d+$/.test(host) && new URL(`https://${host}/`).hostname === host;
  } catch {
    return false;
  }
}

export function isFolder(text) {
  try {
    const url = new URL(text);
    return url.protocol === 'https:' && !/^\[|\.\d+$/.test(url.hostname) && !url.username && !url.password
      && !/[?#]/.test(text) && url.href === text && text.endsWith('/');
  } catch {
    return false;
  }
}

/** Новый домен становится действующим, все прежние — старыми: выданные с ними ключи ещё подходят. */
export function changeHosts(config, hosts) {
  const old = [...config.subscriptionHosts, ...config.oldSubscriptionHosts].filter((h) => !hosts.includes(h));
  return { ...config, subscriptionHosts: hosts, oldSubscriptionHosts: [...new Set(old)] };
}
