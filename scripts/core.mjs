// Своя сборка ядра: исходники официального релиза плюс правки из core/patches.
//   node scripts/core.mjs            собрать xray.exe и libXray.aar в core/bin
//   node scripts/core.mjs --again    собрать второй раз с нуля и сравнить с готовым: должно совпасть байт в байт.
//                                    28.12.2026 компилятор Go один раз упал сам по себе, отсюда и проверка
// Что и из чего собирать — core/versions.json → build. Нет этого раздела — ядро официальное, и скрипт
// не нужен. Обычно его вызывает scripts/fetch.mjs.
//
// Go, исходники и готовые файлы лежат в ~/.abs-vpn/core-build. В систему ничего не ставится.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { androidEnv } from './android.mjs';
import { checkDns } from './core-check.mjs';
import { unzip } from './lib-zip.mjs';

const CORE = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'core');
const HOME = path.join(os.homedir(), '.abs-vpn', 'core-build');
const sha256 = (data) => createHash('sha256').update(data).digest('hex');

function run(command, args, options = {}) {
  const { status, error, stdout } = spawnSync(command, args, { stdio: ['ignore', 'pipe', 'inherit'], maxBuffer: 2 ** 28, ...options });
  if (status !== 0) throw new Error(`${path.basename(command)} ${args.slice(0, 3).join(' ')}: ${error?.message ?? `код ${status}`}`);
  return stdout?.toString() ?? '';
}

/** Файл из сети. Связь иногда обрывается на ровном месте, поэтому попыток три. */
async function download(url) {
  for (let left = 2; ; left--) {
    try {
      const res = await fetch(url);
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      return Buffer.from(await res.arrayBuffer());
    } catch (error) {
      if (!left) throw new Error(`${url}: ${error.cause?.message ?? error.message}`, { cause: error });
      console.log('  не скачалось, пробую ещё раз');
      await new Promise((r) => setTimeout(r, 3000));
    }
  }
}

/** Go нужной версии в своей папке. */
async function installGo({ version, url, sha256: expected }) {
  const dir = path.join(HOME, `go-${version}`);
  const exe = path.join(dir, 'go', 'bin', 'go.exe');
  if (fs.existsSync(path.join(dir, 'ready'))) return path.join(dir, 'go');
  console.log(`  Go ${version}: скачиваю`);
  const zip = await download(url);
  if (sha256(zip) !== expected) throw new Error(`${url}: SHA-256 не совпал`);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  const file = path.join(dir, 'go.zip');
  fs.writeFileSync(file, zip);
  // Код возврата не смотрим: tar пропускает два тестовых файла Go с необычной буквой в имени.
  spawnSync(path.join(process.env.SystemRoot, 'System32', 'tar.exe'), ['-xf', file, '-C', dir], { stdio: 'ignore' });
  fs.rmSync(file);
  if (!run(exe, ['version'], { env: { ...process.env, GOTOOLCHAIN: 'local' } }).includes(`go${version} `)) throw new Error('Go не распаковался');
  fs.writeFileSync(path.join(dir, 'ready'), '');
  return path.join(dir, 'go');
}

/** Исходники ровно того коммита, что записан в versions.json, и правка поверх них. */
function checkout(dir, { repo, commit, patch }) {
  fs.mkdirSync(dir, { recursive: true });
  // Без перевода строк Windows: иначе правка не ляжет.
  const git = (...args) => run('git', ['-c', 'core.autocrlf=false', '-c', 'core.longpaths=true', '-c', 'advice.detachedHead=false', ...args], { cwd: dir });
  git('init', '-q');
  git('fetch', '-q', '--depth', '1', repo, commit);
  git('checkout', '-q', 'FETCH_HEAD');
  if (git('rev-parse', 'HEAD').trim() !== commit) throw new Error(`${repo}: не тот коммит`);
  if (patch) git('apply', path.join(CORE, patch));
}

/** Папка NDK: из ANDROID_NDK_HOME или последняя в Android SDK. Нет — null. */
function findNdk(sdk) {
  if (process.env.ANDROID_NDK_HOME) return process.env.ANDROID_NDK_HOME;
  const dir = path.join(sdk, 'ndk');
  const last = fs.existsSync(dir) && fs.readdirSync(dir).sort((a, b) => a.localeCompare(b, 'en', { numeric: true })).at(-1);
  return last ? path.join(dir, last) : null;
}

/** gomobile пишет в библиотеку полный путь к исходникам. Временный диск прячет имя пользователя. */
function withDrive(dir, work) {
  const drive = ['Q', 'R', 'U', 'V', 'W', 'X', 'Y'].map((l) => `${l}:`).find((l) => !fs.existsSync(`${l}\\`));
  if (!drive) throw new Error('нет свободной буквы диска');
  run('subst', [drive, dir]);
  try {
    return work(`${drive}\\`);
  } finally {
    spawnSync('subst', [drive, '/D']);
  }
}

/** Файлы уйдут людям: пути к домашней папке, а в нём имя пользователя, в них быть не должно. */
function noHomePath(files) {
  const home = os.homedir().toLowerCase();
  for (const [name, data] of Object.entries(files)) {
    const text = data.toString('latin1').toLowerCase();
    if (text.includes(home) || text.includes(home.replaceAll('\\', '/'))) throw new Error(`${name}: внутри путь к домашней папке`);
  }
}

/**
 * Собирает ядро и возвращает содержимое файлов: { 'bin/windows/xray.exe': Buffer, … }.
 * Без Android NDK файла для Android не будет: приложение для Android без NDK всё равно не собрать.
 */
export async function buildCore(versions, { again = false } = {}) {
  const { go, mobile, sources, files, mark, why } = versions.build;
  const cache = path.join(HOME, again ? 'cache-again' : 'cache');
  const patches = Object.values(sources).filter((s) => s.patch).map((s) => fs.readFileSync(path.join(CORE, s.patch)));
  const key = sha256(JSON.stringify([go, mobile, sources, mark]) + patches.map(sha256).join()).slice(0, 16);
  const out = path.join(HOME, 'out', key);
  const sdk = process.env.ANDROID_HOME ?? path.join(process.env.LOCALAPPDATA, 'Android', 'Sdk');
  const ndk = findNdk(sdk);
  const wanted = Object.entries(files).filter(([product]) => product !== 'libxray' || ndk);
  const ready = (target) => path.join(out, path.basename(target));
  const missing = wanted.filter(([, target]) => again || !fs.existsSync(ready(target))).map(([product]) => product);

  if (missing.length) {
    console.log(`Своё ядро ${versions.xray.version}: ${why}`);
    const goroot = await installGo(go);
    const src = path.join(HOME, 'src');
    fs.rmSync(src, { recursive: true, force: true });
    if (again) fs.rmSync(cache, { recursive: true, force: true });
    fs.mkdirSync(out, { recursive: true });
    for (const [name, source] of Object.entries(sources)) checkout(path.join(src, name), source);

    const gopath = path.join(HOME, 'gopath');
    const env = {
      ...androidEnv(), GOROOT: goroot, GOPATH: gopath, GOCACHE: cache,
      GOENV: 'off', GOTOOLCHAIN: 'local', GOFLAGS: '-modcacherw', ANDROID_HOME: sdk, ...(ndk && { ANDROID_NDK_HOME: ndk }),
    };
    // В Windows переменная может называться и Path, и PATH: вторая копия сбила бы поиск программ.
    const names = Object.keys(env).filter((k) => k.toUpperCase() === 'PATH');
    const oldPath = env[names[0]];
    for (const k of names) delete env[k];
    env.PATH = [path.join(goroot, 'bin'), path.join(gopath, 'bin'), oldPath].join(';');
    const goExe = path.join(goroot, 'bin', 'go.exe');
    const utls = 'github.com/refraction-networking/utls=../utls';

    // Параметры — как в официальных сборках: .github/workflows/release.yml у Xray, build/app/android.py у libXray.
    // Готовый файл получает своё имя последним: оборванная сборка не сойдёт за удачную.
    const build = {
      xray() {
        console.log('  xray.exe…');
        const at = { cwd: path.join(src, 'xray'), env: { ...env, CGO_ENABLED: '0' } };
        const file = path.join(src, 'xray.exe');
        run(goExe, ['mod', 'edit', '-replace', utls], at);
        run(goExe, ['build', '-o', file, '-trimpath', '-buildvcs=false', '-gcflags=all=-l=4',
          `-ldflags=-X github.com/xtls/xray-core/core.build=${mark} -s -w -buildid=`, './main'], at);
        const about = run(file, ['version']);
        if (!about.startsWith(`Xray ${versions.xray.version} `) || !about.includes(` ${mark} `)) throw new Error(`собралось не то ядро: ${about.split('\n')[0]}`);
        noHomePath({ 'xray.exe': fs.readFileSync(file) });
        return file;
      },
      libxray() {
        console.log('  libXray.aar, несколько минут…');
        const file = path.join(src, 'libXray.aar');
        withDrive(src, (drive) => {
          const at = { cwd: path.join(drive, 'libxray'), env };
          run(goExe, ['mod', 'edit', '-replace', 'github.com/xtls/xray-core=../xray', '-replace', utls], at);
          run(goExe, ['get', '-tool', `golang.org/x/mobile/cmd/gobind@${mobile}`], at);
          run(goExe, ['install', `golang.org/x/mobile/cmd/gomobile@${mobile}`, `golang.org/x/mobile/cmd/gobind@${mobile}`], at);
          run(path.join(gopath, 'bin', 'gomobile.exe'), ['bind', '-target', 'android', '-androidapi', '21', '-trimpath',
            '-ldflags=-checklinkname=0 -s -w -buildid= -extldflags=-Wl,-z,max-page-size=16384', '-o', file, '.'], at);
        });
        const inside = unzip(fs.readFileSync(file), () => true);
        for (const abi of ['arm64-v8a', 'armeabi-v7a', 'x86_64']) if (!inside[`jni/${abi}/libgojni.so`]) throw new Error(`libXray.aar: нет ${abi}`);
        noHomePath(inside);
        return file;
      },
    };
    for (const product of missing) {
      const file = build[product]();
      const before = again && fs.existsSync(ready(files[product])) && fs.readFileSync(ready(files[product]));
      if (before && !before.equals(fs.readFileSync(file))) throw new Error(`${path.basename(file)}: две сборки не совпали, ни одной не верить. Удалите ${out} и соберите заново`);
      if (before) console.log(`  ${path.basename(file)}: совпал с прошлой сборкой байт в байт`);
      fs.renameSync(file, ready(files[product]));
    }
    if (again) fs.rmSync(cache, { recursive: true, force: true });
  }
  // У libXray.aar суммы нет: файл зависит ещё и от версии NDK.
  const sum = sha256(fs.readFileSync(ready(files.xray)));
  if (sum !== versions.build.sha256) throw new Error(`xray.exe: SHA-256 ${sum}, а в core/versions.json записан другой`);
  if (missing.length) await checkDns(ready(files.xray));
  return Object.fromEntries(wanted.map(([, target]) => [target, fs.readFileSync(ready(target))]));
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const versions = JSON.parse(fs.readFileSync(path.join(CORE, 'versions.json'), 'utf8'));
    if (!versions.build) throw new Error('в core/versions.json нет раздела build: ядро официальное');
    for (const [rel, data] of Object.entries(await buildCore(versions, { again: process.argv.includes('--again') }))) {
      const file = path.join(CORE, rel);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, data);
      console.log(`  ${rel}  ${(data.length / 1e6).toFixed(1)} МБ`);
    }
  } catch (error) {
    console.error('Ошибка: ' + error.message);
    process.exit(1);
  }
}
