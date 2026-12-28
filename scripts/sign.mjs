// Подпись выпуска на GitHub: node scripts/sign.mjs <папка со сборкой> <папка для готовых файлов>
// Отдельный шаг, потому что ключ видит только он: сборка со сторонними библиотеками идёт без ключа,
// и у этого файла зависимостей нет. Ключ — в переменной ABS_ANDROID_KEY, её кладёт в секреты GitHub
// команда владельца `node scripts/release.mjs secret`.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { FILES, buildTool, checkApk, output } from './lib-release.mjs';

const [from, to] = process.argv.slice(2);
if (!from || !to) {
  console.error('Использование: node scripts/sign.mjs <папка со сборкой> <папка для готовых файлов>');
  process.exit(2);
}
const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const { version } = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'));
const secret = process.env.ABS_ANDROID_KEY;
if (!secret) throw new Error('Нет ключа: переменная ABS_ANDROID_KEY пустая');
const key = JSON.parse(Buffer.from(secret, 'base64').toString('utf8'));

const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'abs-sign-'));
try {
  const store = path.join(temp, 'key');
  fs.writeFileSync(store, Buffer.from(key.store, 'base64'), { mode: 0o600 });
  fs.mkdirSync(to, { recursive: true });
  for (const [, built, name] of FILES) {
    const source = path.join(from, `ABS-VPN-${version}-${built}`);
    const ready = path.join(to, name);
    if (!name.endsWith('.apk')) {
      fs.copyFileSync(source, ready);
      console.log(`✔ ${name}: без изменений`);
      continue;
    }
    // Пароли — через переменные: в списке процессов и в журнале их нет.
    output(buildTool('apksigner'), ['sign', '--ks', store, '--ks-type', 'PKCS12', '--ks-key-alias', key.keyAlias,
      '--ks-pass', 'env:ABS_STORE_PASS', '--key-pass', 'env:ABS_KEY_PASS', '--v4-signing-enabled', 'false', '--out', ready, source],
    { env: { ...process.env, ABS_ANDROID_KEY: '', ABS_STORE_PASS: key.storePassword, ABS_KEY_PASS: key.keyPassword } });
    output(buildTool('zipalign'), ['-c', '-P', '16', '4', ready]);
    checkApk(ready);
    console.log(`✔ ${name}: подписан`);
  }
} finally {
  fs.rmSync(temp, { recursive: true, force: true });
}
