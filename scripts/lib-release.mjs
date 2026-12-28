// Общее для выпуска: scripts/build.mjs, scripts/sign.mjs и scripts/release.mjs.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

/** Репозиторий, где собираются выпуски: .github/workflows/release.yml. */
export const REPO = 'anotherboringhuman/abs-vpn-client';

/**
 * Имена на сайте: [платформа, как назвала сборка, как называется у людей]. Номера версии в них нет,
 * поэтому ссылки на сайте и в боте не меняются. Приложение берёт имя из app.json и сверяет SHA-256.
 */
export const FILES = [
  ['windows-x64', 'windows-x64-setup.exe', 'ABS-VPN-windows-setup.exe'],
  ['android-arm64', 'android-arm64.apk', 'ABS-VPN-android.apk'],
  ['android-armv7', 'android-armv7.apk', 'ABS-VPN-android-armv7.apk'],
];

/** SHA-256 сертификата, которым подписаны все настоящие APK. С другим Android не поставит обновление. */
export const ANDROID_CERT = '402b042666031b6b397654753bc339cf65418b72c7f4af888f530a61c7e2fb9d';

/** Программа из последних Android build-tools: apksigner, zipalign. */
export function buildTool(name) {
  const sdk = process.env.ANDROID_HOME ?? process.env.ANDROID_SDK_ROOT ?? path.join(os.homedir(), 'AppData', 'Local', 'Android', 'Sdk');
  const tools = path.join(sdk, 'build-tools');
  const latest = fs.readdirSync(tools).filter((d) => /^\d+\.\d+\.\d+$/.test(d)).sort((a, b) => a.localeCompare(b, undefined, { numeric: true })).pop();
  const file = path.join(tools, latest ?? '', name);
  return [file, `${file}.exe`, `${file}.bat`].find((f) => fs.existsSync(f)) ?? file;
}

/** Запускает программу и возвращает её вывод. Не получилось — ошибка с текстом программы. */
export function output(file, args, options = {}) {
  // .bat без оболочки Node не запускает.
  const shell = file.endsWith('.bat');
  const quote = (a) => (shell ? `"${a}"` : a);
  const { status, stdout, stderr, error } = spawnSync(quote(file), args.map(quote), { encoding: 'utf8', shell, ...options });
  if (status !== 0) throw new Error(`${path.basename(file)}: ${(stderr || stdout || error?.message || '').trim()}`);
  return stdout;
}

/** Подпись APK верна и сделана настоящим ключом. */
export function checkApk(apk) {
  const text = output(buildTool('apksigner'), ['verify', '--print-certs', apk]);
  const certs = [...text.matchAll(/certificate SHA-256 digest: ([0-9a-f]{64})/g)].map((m) => m[1]);
  if (!certs.length || certs.some((c) => c !== ANDROID_CERT)) throw new Error(`${path.basename(apk)}: подписан не тем ключом`);
}
