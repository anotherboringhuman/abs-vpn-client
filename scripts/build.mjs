// Сборка установочных файлов в release/.
//   node scripts/build.mjs windows android
// По умолчанию сборка тестовая: «ABS VPN Test», имя пакета с .test, APK подписан тестовым ключом
// из ~/.abs-vpn (создаётся сам). Настоящий релиз собирает scripts/release.mjs: он задаёт
// ABS_RELEASE=1 и ABS_KEYSTORE_PROPERTIES, файлы — в release/site. На GitHub вместо ключа задано
// ABS_UNSIGNED=1: APK без подписи, её отдельным шагом ставит scripts/sign.mjs.
import { spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { androidEnv } from './android.mjs';
import { buildTool } from './lib-release.mjs';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const { version } = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'));
const isRelease = process.env.ABS_RELEASE === '1';
const isUnsigned = isRelease && process.env.ABS_UNSIGNED === '1';
// Настоящие файлы отдельно от тестовых: у тех и других одинаковые имена.
const releaseDir = path.join(root, 'release', ...(isRelease ? ['site'] : []));
const platforms = process.argv.slice(2);
if (!platforms.length || platforms.some((p) => !['windows', 'android'].includes(p))) {
  console.error('Использование: node scripts/build.mjs windows android');
  process.exit(2);
}

function run(command, options = {}) {
  console.log(`\n▶ ${command}`);
  const { status } = spawnSync(command, { cwd: root, stdio: 'inherit', shell: true, ...options });
  if (status !== 0) {
    console.error(`✖ Команда завершилась с ошибкой (${status}): ${command}`);
    process.exit(status ?? 1);
  }
}

/** Файлы ядра и геобаз из core/versions.json. Нет хотя бы одного — качаем всё. */
function ensureCore() {
  const versions = JSON.parse(fs.readFileSync(path.join(root, 'core', 'versions.json'), 'utf8'));
  const wanted = [
    ...Object.values(versions.xray['windows-x64'].files),
    ...(platforms.includes('android') ? Object.values(versions.libxray.android.files) : []),
    'geo/geoip.dat',
    'geo/geosite.dat',
  ];
  const missing = wanted.filter((f) => !fs.existsSync(path.join(root, 'core', f)));
  if (missing.length) {
    console.log(`Нет файлов ядра (${missing.join(', ')}), скачиваю…`);
    run('node scripts/fetch.mjs');
  }
}

/** Последний изменённый файл, подходящий под фильтр, не старше начала сборки. */
function newest(dir, filter, since) {
  if (!fs.existsSync(dir)) return null;
  const found = [];
  const walk = (d) => {
    for (const entry of fs.readdirSync(d, { withFileTypes: true })) {
      const full = path.join(d, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (filter(full)) found.push({ full, mtime: fs.statSync(full).mtimeMs });
    }
  };
  walk(dir);
  return found.filter((f) => f.mtime >= since).sort((a, b) => b.mtime - a.mtime)[0]?.full ?? null;
}

function copyOut(from, name) {
  const to = path.join(releaseDir, name);
  fs.copyFileSync(from, to);
  const mb = (fs.statSync(to).size / 1024 / 1024).toFixed(1);
  console.log(`✔ ${path.relative(root, to).replaceAll('\\', '/')} (${mb} МБ)`);
  return to;
}

/**
 * Rust записывает в программу полные пути к библиотекам, а в них — имя пользователя компьютера.
 * Настройка в файле, а не в RUSTFLAGS: переменная отменила бы настройки, которые Tauri задаёт для Android.
 */
function hideHome() {
  const file = path.join(root, '.cargo', 'config.toml');
  const text = `# Создаёт scripts/build.mjs, в git не хранится.
[target.'cfg(all())']
rustflags = [${JSON.stringify(`--remap-path-prefix=${os.homedir()}=~`)}]
`;
  // Новое время файла заставило бы Cargo собирать всё заново.
  if (fs.existsSync(file) && fs.readFileSync(file, 'utf8') === text) return;
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text);
}

/** Останавливает сборку, если имя пользователя всё-таки попало в программу. */
function checkNoHome(...files) {
  const home = os.homedir().toLowerCase();
  for (const file of files) {
    const text = fs.readFileSync(file).toString('latin1').toLowerCase();
    if ([home, home.replaceAll('\\', '/')].some((h) => text.includes(Buffer.from(h).toString('latin1')))) {
      throw new Error(`${path.relative(root, file)}: внутри путь к домашней папке этого компьютера`);
    }
  }
}

function buildWindows() {
  const started = Date.now();
  // Служба собирается первой: установщик кладёт её рядом с приложением (tauri.service.conf.json).
  run('cargo build --release -p abs-service');
  const overlay = isRelease ? '' : ' --config src-tauri/tauri.test.conf.json';
  run(`npx tauri build --bundles nsis${overlay} --config src-tauri/tauri.service.conf.json`);
  const exe = newest(path.join(root, 'target', 'release', 'bundle', 'nsis'), (f) => f.endsWith('-setup.exe'), started);
  if (!exe) throw new Error('Установщик NSIS не найден в target/release/bundle/nsis');
  checkNoHome(...['abs-service.exe', 'abs-vpn.exe'].map((f) => path.join(root, 'target', 'release', f)));
  copyOut(exe, `ABS-VPN-${version}-windows-x64-setup.exe`);
}

/** Тестовый ключ подписи APK: один на компьютер, лежит вне проекта. */
function ensureTestKeystore() {
  const dir = path.join(os.homedir(), '.abs-vpn');
  const props = path.join(dir, 'test-keystore.properties');
  if (fs.existsSync(props)) return;
  fs.mkdirSync(dir, { recursive: true });
  const store = path.join(dir, 'test-release.jks');
  const password = randomBytes(18).toString('base64url');
  const keytool = process.env.JAVA_HOME ? path.join(process.env.JAVA_HOME, 'bin', 'keytool') : 'keytool';
  console.log(`Создаю тестовый ключ подписи APK: ${store}`);
  const { status } = spawnSync(
    keytool,
    ['-genkeypair', '-keystore', store, '-storetype', 'PKCS12', '-alias', 'abs-test', '-keyalg', 'RSA', '-keysize', '3072',
      '-validity', '10000', '-dname', 'CN=ABS VPN Test', '-storepass', password, '-keypass', password],
    { stdio: ['ignore', 'ignore', 'inherit'] },
  );
  if (status !== 0) throw new Error('keytool не создал ключ');
  fs.writeFileSync(
    props,
    [`storeFile=${store.replaceAll('\\', '/')}`, `storePassword=${password}`, 'keyAlias=abs-test', `keyPassword=${password}`, ''].join('\n'),
    { mode: 0o600 },
  );
}

function buildAndroid() {
  if (!isRelease) ensureTestKeystore();
  const outputs = path.join(root, 'src-tauri', 'gen', 'android', 'app', 'build', 'outputs', 'apk');
  // Для Android ничего не изменилось — Gradle оставит прежний APK, и ниже он сойдёт за старый.
  for (const abi of ['arm64', 'arm']) fs.rmSync(path.join(outputs, abi, 'release'), { recursive: true, force: true });
  const started = Date.now();
  run('npx tauri android build --apk --split-per-abi --target aarch64 --target armv7', { env: androidEnv() });
  for (const target of ['aarch64-linux-android', 'armv7-linux-androideabi']) {
    checkNoHome(path.join(root, 'target', target, 'release', 'libabs_vpn_lib.so'));
  }
  for (const [abi, name] of [['arm64', 'arm64'], ['arm', 'armv7']]) {
    const apk = newest(outputs, (f) => f.endsWith('.apk') && path.basename(path.dirname(path.dirname(f))) === abi, started);
    if (!apk) throw new Error(`APK для ${name} не найден в ${outputs}`);
    const out = copyOut(apk, `ABS-VPN-${version}-android-${name}.apk`);
    if (isUnsigned) continue;
    run(`"${buildTool('apksigner')}" verify "${out}"`);
    console.log(`✔ Подпись APK ${name} в порядке`);
  }
}

ensureCore();
hideHome();
fs.mkdirSync(releaseDir, { recursive: true });
console.log(isRelease ? `Сборка: НАСТОЯЩИЙ РЕЛИЗ${isUnsigned ? ', APK без подписи' : ''}` : 'Сборка: тестовая (ABS VPN Test)');
if (platforms.includes('windows')) buildWindows();
if (platforms.includes('android')) buildAndroid();
