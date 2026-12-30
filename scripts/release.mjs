// Выпуск настоящей версии и смена доменов. Инструкция для владельца — docs/app-json.md.
//   node scripts/release.mjs keys                 — один раз: создать ключи подписи
//   node scripts/release.mjs version 1.0.1        — поставить номер версии
//   node scripts/release.mjs secret               — один раз: положить ключ Android в секреты GitHub
//   node scripts/release.mjs fetch                — забрать версию, собранную на GitHub, и подписать app.json
//   node scripts/release.mjs build                — запасной путь: собрать здесь, если GitHub недоступен
//   node scripts/release.mjs domain new.site.com  — сменить домен подписки (можно несколько)
//   node scripts/release.mjs download https://new.site.com/app/  — сменить запасной адрес скачивания
//   node scripts/release.mjs check                — проверить, что всё загружено; после этого версия считается выпущенной
// Закрытые ключи лежат вне проекта, в %USERPROFILE%\.abs-vpn\release, и на экран не выводятся.
import { spawnSync } from 'node:child_process';
import { createHash, createPrivateKey, generateKeyPairSync, randomBytes } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { changeHosts, isFolder, isHost, open, publicKeyOf, seal } from './lib-notice.mjs';
import { FILES, REPO, checkApk, output } from './lib-release.mjs';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const configFile = path.join(root, 'config', 'app.json');
/**
 * `release` — последняя выпущенная версия: её данные попадают в app.json и при смене домена.
 * `next` — собранная, но ещё не загруженная: людям её не предлагаем, пока не прошёл `check`.
 */
const releaseFile = path.join(root, 'config', 'release.json');
const site = path.join(root, 'release', 'site');
const keys = process.env.ABS_RELEASE_KEYS ?? path.join(os.homedir(), '.abs-vpn', 'release');
const noticeKey = path.join(keys, 'app-json.key');
const androidProps = path.join(keys, 'android.properties');

const readJson = (file) => JSON.parse(fs.readFileSync(file, 'utf8'));
const readConfig = () => readJson(configFile);
const readRelease = () => (fs.existsSync(releaseFile) ? readJson(releaseFile) : { seq: 0, release: null, next: null });
const writeRelease = (value) => fs.writeFileSync(releaseFile, `${JSON.stringify(value, null, 2)}\n`);

function stop(message) {
  console.error(`✖ ${message}`);
  process.exit(1);
}

/** Меняет в config/app.json только названные поля, остальной текст файла остаётся как был. */
function patchConfig(changes) {
  let text = fs.readFileSync(configFile, 'utf8');
  for (const [field, value] of Object.entries(changes)) {
    const found = new RegExp(`("${field}": )("[^"]*"|\\[[^\\]]*\\])`, 'g');
    if ((text.match(found) ?? []).length !== 1) stop(`config/app.json: не нашлось поле ${field}`);
    const list = Array.isArray(value) ? `[${value.map((v) => JSON.stringify(v)).join(', ')}]` : JSON.stringify(value);
    text = text.replace(found, (_, name) => name + list);
  }
  JSON.parse(text);
  fs.writeFileSync(configFile, text);
}

/** Что делать, если папки с ключами нет. После создания ключей новые не нужны никогда. */
function noKeys(file) {
  if (readConfig().updates.publicKey === 'TODO') return `Нет файла ${file}. Создать ключи: node scripts/release.mjs keys`;
  return `Нет файла ${file}. Ключи уже созданы раньше, новые делать нельзя: установленные приложения не обновятся.
  Верните папку с ключами на место или назовите ту, где она лежит: $env:ABS_RELEASE_KEYS = 'E:\\abs-vpn-keys'`;
}

function createKeys() {
  if (readConfig().updates.publicKey !== 'TODO') stop(noKeys(noticeKey).replace(/^Нет файла .*?\. /, ''));
  if (fs.existsSync(noticeKey) || fs.existsSync(androidProps)) {
    stop(`Ключи уже есть: ${keys}\n  Новые не создаю: с другими ключами установленные приложения не обновятся.`);
  }
  fs.mkdirSync(keys, { recursive: true });
  const store = path.join(keys, 'android.jks');
  const password = randomBytes(24).toString('base64url');
  const keytool = process.env.JAVA_HOME ? path.join(process.env.JAVA_HOME, 'bin', 'keytool') : 'keytool';
  const { status, stderr } = spawnSync(
    keytool,
    ['-genkeypair', '-keystore', store, '-storetype', 'PKCS12', '-alias', 'abs-vpn', '-keyalg', 'RSA', '-keysize', '4096',
      '-validity', '18250', '-dname', 'CN=ABS VPN', '-storepass:env', 'ABS_STORE_PASS', '-keypass:env', 'ABS_STORE_PASS'],
    { stdio: ['ignore', 'ignore', 'pipe'], encoding: 'utf8', env: { ...process.env, ABS_STORE_PASS: password } },
  );
  if (status !== 0) stop(`keytool не создал ключ Android. Нужна Java: переменная JAVA_HOME или keytool в PATH\n${stderr ?? ''}`);
  fs.writeFileSync(
    androidProps,
    ['storeFile=android.jks', `storePassword=${password}`, 'keyAlias=abs-vpn', `keyPassword=${password}`, ''].join('\n'),
    { mode: 0o600, flag: 'wx' },
  );
  const { privateKey } = generateKeyPairSync('ed25519');
  fs.writeFileSync(noticeKey, privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600, flag: 'wx' });
  patchConfig({ publicKey: publicKeyOf(privateKey) });
  console.log(`✔ Ключи созданы: ${keys}
✔ Открытый ключ записан в config/app.json

ВАЖНО. Скопируйте всю папку ${keys}
в два места вне этого компьютера: например, на флешку и в менеджер паролей.
  • Потеряете папку — установленные приложения больше не смогут обновиться.
  • Покажете её кому-то — он сможет выпускать обновления от вашего имени.
Никому её не отправляйте, в том числе в чат с Claude.`);
}

function privateNoticeKey(config) {
  if (!fs.existsSync(noticeKey)) stop(noKeys(noticeKey));
  const key = createPrivateKey(fs.readFileSync(noticeKey));
  if (publicKeyOf(key) !== config.updates.publicKey) {
    stop('Ключ на этом компьютере не тот, что вшит в приложение (config/app.json → updates.publicKey)');
  }
  return key;
}

/**
 * Откуда качать именно эту версию. Адрес «последняя» на GitHub меняется сразу после сборки, раньше,
 * чем о новой версии узнают приложения, и файл не сошёлся бы с суммой. Поэтому пишем адрес с номером.
 */
const downloadsOf = (config, release) =>
  config.updates.downloads.map((base) => (release ? base.replace(/\/releases\/latest\/download\/$/, `/releases/download/v${release.version}/`) : base));
const onGithub = (base) => base.startsWith('https://github.com/');

/** Подписывает app.json: домены из config/app.json и версия, которую предлагать. */
function writeNotice(release, next) {
  const config = readConfig();
  if (![...config.subscriptionHosts, ...config.oldSubscriptionHosts].every(isHost) || !config.updates.downloads.every(isFolder)) {
    stop('config/app.json: в списке доменов или адресов скачивания ошибка, приложение такой файл не примет');
  }
  const key = privateNoticeKey(config);
  // Число только растёт: приложение не берёт файл старее того, что у него есть.
  const seq = Math.max(Math.floor(Date.now() / 1000), readRelease().seq + 1);
  const content = {
    seq,
    subscriptionHosts: config.subscriptionHosts,
    oldSubscriptionHosts: config.oldSubscriptionHosts,
    downloads: downloadsOf(config, next ?? release),
    release: next ?? release,
  };
  fs.mkdirSync(site, { recursive: true });
  fs.writeFileSync(path.join(site, 'app.json'), seal(content, key));
  writeRelease({ seq, release, next });
  const offered = content.release;
  console.log(`✔ release/site/app.json подписан (№${seq}). Внутри:
  действующие домены: ${content.subscriptionHosts.join(', ')}
  прежние домены: ${content.oldSubscriptionHosts.join(', ') || 'нет'}
  скачивание: ${content.downloads.join(', ')}
  версия: ${offered ? offered.version : 'не предлагается'}`);
}

function whereToPut() {
  const [first, ...rest] = readConfig().updates.places;
  return `Файл release/site/app.json загрузите во все места, в любом порядке:
${[first, ...rest].map((p) => `  • ${p.replace('raw.githubusercontent.com/', 'github.com/').replace('/main/', ' (ветка main): ')}`).join('\n')}
Потом проверьте: node scripts/release.mjs check`;
}

/** Номер версии в обоих файлах сразу и в Cargo.lock. */
function setVersion([version]) {
  if (!/^\d+\.\d+\.\d+$/.test(version ?? '')) stop('Напишите номер из трёх чисел: node scripts/release.mjs version 1.0.1');
  for (const [name, pattern] of [['package.json', /("version": ")[^"]+(")/], ['Cargo.toml', /(\[workspace\.package\][^[]*?\nversion = ")[^"]+(")/]]) {
    const file = path.join(root, name);
    const text = fs.readFileSync(file, 'utf8');
    if (!pattern.test(text)) stop(`${name}: не нашлась версия`);
    fs.writeFileSync(file, text.replace(pattern, (_, a, b) => a + version + b));
  }
  const { status } = spawnSync('cargo', ['update', '--workspace', '--offline', '--quiet'], { cwd: root, stdio: 'inherit' });
  if (status !== 0) stop('Cargo.lock не обновился');
  console.log(`✔ Версия ${version}`);
}

/** GitHub CLI: сразу после установки его ещё нет в PATH открытых окон. */
function gh(args, options) {
  const installed = path.join(process.env.ProgramFiles ?? '', 'GitHub CLI', 'gh.exe');
  return output(fs.existsSync(installed) ? installed : 'gh', args, options);
}

/** Ключ Android уходит из файла прямо в секрет GitHub: ни на экране, ни в буфере обмена его нет. */
function sendSecret() {
  if (!fs.existsSync(androidProps)) stop(noKeys(androidProps));
  const props = Object.fromEntries(
    fs.readFileSync(androidProps, 'utf8').split(/\r?\n/).filter((l) => l.includes('=')).map((l) => [l.slice(0, l.indexOf('=')), l.slice(l.indexOf('=') + 1)]),
  );
  const { storePassword, keyAlias, keyPassword } = props;
  const store = fs.readFileSync(path.resolve(keys, props.storeFile)).toString('base64');
  const value = Buffer.from(JSON.stringify({ store, storePassword, keyAlias, keyPassword })).toString('base64');
  const environment = `repos/${REPO}/environments/release`;
  try {
    if (gh(['api', `repos/${REPO}`, '--jq', '.private']).trim() !== 'false') {
      stop(`Репозиторий ${REPO} ещё закрытый. Сначала откройте его: в закрытом бесплатном GitHub не даёт отдельной защиты для ключа`);
    }
    // Ключ достаётся только сборкам по меткам v*, а не любой ветке.
    gh(['api', '--method', 'PUT', environment, '--input', '-'], {
      input: JSON.stringify({ deployment_branch_policy: { protected_branches: false, custom_branch_policies: true } }),
    });
    const policies = JSON.parse(gh(['api', `${environment}/deployment-branch-policies`])).branch_policies;
    if (!policies.some((p) => p.name === 'v*' && p.type === 'tag')) {
      gh(['api', '--method', 'POST', `${environment}/deployment-branch-policies`, '-f', 'name=v*', '-f', 'type=tag']);
    }
    gh(['secret', 'set', 'ABS_ANDROID_KEY', '--env', 'release', '--repo', REPO], { input: value });
  } catch (e) {
    stop(`${e.message}\n  Нужен GitHub CLI: winget install GitHub.cli, потом gh auth login`);
  }
  console.log(`✔ Ключ Android лежит в секретах ${REPO}, его получают только сборки по меткам v*`);
}

/** Версии в package.json и Cargo.toml одинаковые. */
function currentVersion() {
  const { version } = readJson(path.join(root, 'package.json'));
  const cargo = /\[workspace\.package\][^[]*?\nversion = "([^"]+)"/.exec(fs.readFileSync(path.join(root, 'Cargo.toml'), 'utf8'))?.[1];
  if (cargo !== version) stop(`Версии разные: package.json — ${version}, Cargo.toml — ${cargo}. Поставить одну: node scripts/release.mjs version ${version}`);
  return version;
}

/** Файлы версии, собранной на GitHub: скачать, проверить и подписать app.json. */
async function fetchRelease() {
  privateNoticeKey(readConfig());
  const version = currentVersion();
  const api = `https://api.github.com/repos/${REPO}/releases/tags/v${version}`;
  const { assets } = JSON.parse((await get(api).catch((e) => stop(`Версии ${version} на GitHub нет (${e.message}). Сборка: https://github.com/${REPO}/actions`))).toString('utf8'));
  // Сначала всё скачать и проверить, и только потом менять release/site.
  const downloaded = await Promise.all(FILES.map(async ([, , name]) => {
    const asset = assets.find((a) => a.name === name) ?? stop(`В выпуске на GitHub нет файла ${name}`);
    const bytes = await get(asset.browser_download_url);
    if (asset.digest !== `sha256:${createHash('sha256').update(bytes).digest('hex')}`) stop(`${name}: скачался не целиком, попробуйте ещё раз`);
    return [name, bytes];
  }));
  fs.rmSync(site, { recursive: true, force: true });
  fs.mkdirSync(site, { recursive: true });
  for (const [name, bytes] of downloaded) {
    const file = path.join(site, name);
    fs.writeFileSync(file, bytes);
    try {
      gh(['attestation', 'verify', file, '--repo', REPO, '--signer-workflow', `${REPO}/.github/workflows/release.yml`, '--source-ref', `refs/tags/v${version}`]);
      if (name.endsWith('.apk')) checkApk(file);
    } catch (e) {
      fs.rmSync(site, { recursive: true, force: true });
      stop(`${name}: ${e.message}`);
    }
    console.log(`✔ ${name}: собран на GitHub из метки v${version}`);
  }
  finish(version);
}

function build() {
  privateNoticeKey(readConfig());
  if (!fs.existsSync(androidProps)) stop(noKeys(androidProps));
  const version = currentVersion();
  fs.rmSync(site, { recursive: true, force: true });
  const { status } = spawnSync('node scripts/build.mjs windows android', {
    cwd: root,
    stdio: 'inherit',
    shell: true,
    env: { ...process.env, ABS_RELEASE: '1', ABS_KEYSTORE_PROPERTIES: androidProps, ABS_TEST_UPDATES: '' },
  });
  if (status !== 0) stop('Сборка не удалась');
  for (const [, built, name] of FILES) fs.renameSync(path.join(site, `ABS-VPN-${version}-${built}`), path.join(site, name));
  finish(version);
}

/** Файлы готовы: подписать app.json и сказать, что загружать. */
function finish(version) {
  const files = {};
  for (const [platform, , name] of FILES) {
    const bytes = fs.readFileSync(path.join(site, name));
    files[platform] = { name, sha256: createHash('sha256').update(bytes).digest('hex'), size: bytes.length };
  }
  writeNotice(readRelease().release, { version, files });
  const own = readConfig().updates.downloads.filter((base) => !onGithub(base));
  console.log(`
Готово: версия ${version}, папка release/site.
С GitHub приложения скачают её сами. Запасное место обновите тоже, поверх прежних файлов: ${own.join(', ') || 'его нет'}
${Object.values(files).map((f) => `  • ${f.name}`).join('\n')}
${whereToPut()}`);
}

/** Смена адресов не выпускает версию, которую собрали, но ещё не загрузили. */
function writeReleasedOnly() {
  const { release, next } = readRelease();
  writeNotice(release, null);
  if (next) console.log(`  Версия ${next.version} собрана, но не выпущена, и сюда не попала. Чтобы выпустить её, соберите заново: node scripts/release.mjs build`);
}

function changeDomain(hosts) {
  const bad = hosts.find((h) => !isHost(h));
  if (!hosts.length || bad !== undefined) stop('Напишите домен без https:// и путей, маленькими буквами: node scripts/release.mjs domain new.site.com');
  const { subscriptionHosts, oldSubscriptionHosts } = changeHosts(readConfig(), hosts);
  patchConfig({ subscriptionHosts, oldSubscriptionHosts });
  writeReleasedOnly();
  console.log(`✔ Домен подписки: ${hosts.join(', ')}. Прежние ключи продолжат работать\n${whereToPut()}`);
}

function changeDownloads(urls) {
  const bad = urls.find((u) => !isFolder(u));
  if (!urls.length || bad !== undefined) stop('Нужен адрес папки с https:// и чертой на конце: node scripts/release.mjs download https://new.site.com/app/');
  // GitHub остаётся первым: меняется только запасное место.
  const downloads = [...new Set([...readConfig().updates.downloads.filter(onGithub), ...urls])];
  patchConfig({ downloads });
  writeReleasedOnly();
  console.log(`✔ Адреса скачивания: ${downloads.join(', ')}\n${whereToPut()}`);
}

async function get(url) {
  const response = await fetch(url, { cache: 'no-store', headers: { 'user-agent': 'Mozilla/5.0' }, signal: AbortSignal.timeout(120_000) });
  if (!response.ok) throw new Error(`ответ ${response.status}`);
  return Buffer.from(await response.arrayBuffer());
}

async function check() {
  const { updates } = readConfig();
  const { seq, release: released, next } = readRelease();
  const release = next ?? released;
  const problems = [];
  const report = (ok, text) => {
    console.log(`${ok ? '✔' : '✖'} ${text}`);
    if (!ok) problems.push(text);
  };
  const files = Object.values(release?.files ?? {});
  await Promise.all([
    ...updates.places.map(async (place) => {
      try {
        const found = open((await get(place)).toString('utf8'), updates.publicKey);
        if (!found) report(false, `${place} — там не наш файл app.json`);
        else if (found.seq !== seq) report(false, `${place} — лежит другой файл (№${found.seq}, а последний №${seq}). GitHub показывает новый через 5–10 минут`);
        else report(true, `${place} — последний`);
      } catch (e) {
        report(false, `${place} — не открывается (${e.message})`);
      }
    }),
    ...downloadsOf({ updates }, release).flatMap((base) =>
      files.map(async (file) => {
        try {
          const same = createHash('sha256').update(await get(base + file.name)).digest('hex') === file.sha256;
          report(same, `${base}${file.name} — ${same ? 'на месте' : 'файл другой, загрузите заново'}`);
        } catch (e) {
          report(false, `${base}${file.name} — не открывается (${e.message})`);
        }
      })),
  ]);
  if (problems.length) stop(`Проблем: ${problems.length}`);
  if (next) {
    writeRelease({ seq, release: next, next: null });
    console.log(`Версия ${next.version} выпущена.`);
  }
  console.log('Всё загружено правильно.');
}

const [command, ...args] = process.argv.slice(2);
const commands = { keys: createKeys, secret: sendSecret, version: () => setVersion(args), fetch: fetchRelease, build, domain: () => changeDomain(args), download: () => changeDownloads(args), check };
if (!Object.hasOwn(commands, command ?? '')) stop('Использование: node scripts/release.mjs keys | secret | version <номер> | fetch | build | domain <домен> | download <адрес> | check');
await commands[command]();
