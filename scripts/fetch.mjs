// Скачивает ядро и геобазы по core/versions.json и сверяет SHA-256.
// Есть раздел build — xray.exe и libXray.aar не скачивает, а собирает сам (scripts/core.mjs).
//   node scripts/fetch.mjs           всё
//   node scripts/fetch.mjs core      только ядро
//   node scripts/fetch.mjs geo       только геобазы RoscomVPN (последний релиз)
//   node scripts/fetch.mjs check     есть ли более новая стабильная версия ядра
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { buildCore } from './core.mjs';
import { categories } from './lib-geo.mjs';
import { unzip } from './lib-zip.mjs';

const CORE = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'core');
const versions = JSON.parse(fs.readFileSync(path.join(CORE, 'versions.json'), 'utf8'));
const sha256 = (buf) => createHash('sha256').update(buf).digest('hex');

async function download(url) {
  const res = await fetch(url, { redirect: 'follow' });
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  return Buffer.from(await res.arrayBuffer());
}

/** Достаёт из zip нужные файлы; не хватает хотя бы одного — ошибка. */
function pick(zip, wanted) {
  const out = unzip(zip, (name) => wanted.includes(name));
  for (const name of wanted) if (!out[name]) throw new Error(`в архиве нет ${name}`);
  return out;
}

function save(rel, data) {
  const file = path.join(CORE, rel);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, data);
  console.log(`  ${rel}  ${(data.length / 1e6).toFixed(1)} МБ`);
}

async function core() {
  // Своё — первым: не собралось — в core/bin не должно тихо остаться официальное ядро.
  const own = versions.build ? await buildCore(versions) : {};
  const ours = Object.values(versions.build?.files ?? {});
  for (const [product, info] of Object.entries(versions).filter(([k]) => k !== 'geo' && k !== 'build')) {
    for (const [platform, item] of Object.entries(info)) {
      if (!item.url) continue;
      console.log(`${product} ${info.version} · ${platform}`);
      const zip = await download(item.url);
      if (sha256(zip) !== item.sha256) throw new Error(`${item.url}: SHA-256 не совпал, файл не сохранён`);
      const files = pick(zip, Object.keys(item.files));
      for (const [name, target] of Object.entries(item.files)) {
        if (!ours.includes(target)) save(target, files[name]);
        else if (own[target]) save(target, own[target]);
        else console.log(`  ${target}: не собран, нет Android NDK. Поставите — повторите node scripts/fetch.mjs core`);
      }
    }
  }
}

async function geo() {
  console.log('Геобазы RoscomVPN');
  const manifest = { updated: new Date().toISOString() };
  for (const [name, item] of Object.entries(versions.geo)) {
    const expected = (await download(item.sha256url)).toString('utf8').trim().split(/\s+/)[0].toLowerCase();
    const data = await download(item.url);
    if (sha256(data) !== expected) throw new Error(`${name}: SHA-256 не совпал, старый файл оставлен`);
    const tmp = path.join(CORE, 'geo', name + '.new');
    fs.mkdirSync(path.dirname(tmp), { recursive: true });
    fs.writeFileSync(tmp, data);
    const cats = categories(tmp);
    fs.renameSync(tmp, path.join(CORE, 'geo', name));
    manifest[name] = { sha256: expected, categories: [...cats.keys()].sort() };
    console.log(`  ${name}  ${(data.length / 1024).toFixed(0)} КБ · категорий: ${cats.size}`);
  }
  fs.writeFileSync(path.join(CORE, 'geo', 'manifest.json'), JSON.stringify(manifest, null, 2) + '\n');
}

async function check() {
  for (const [product, repo] of [['xray', 'XTLS/Xray-core']]) {
    // releases/latest отдаёт последний релиз без пометки pre-release
    const res = await fetch(`https://api.github.com/repos/${repo}/releases/latest`, { headers: { accept: 'application/vnd.github+json' } });
    if (!res.ok) throw new Error(`GitHub ответил ${res.status}. Посмотрите вручную: https://github.com/${repo}/releases`);
    const latest = (await res.json()).tag_name.replace(/^v/, '');
    const current = versions[product].version;
    console.log(latest === current ? `${product} ${current}: последняя стабильная` : `${product}: сейчас ${current}, вышла ${latest}. Обновить: /update-core`);
  }
}

const what = process.argv[2] ?? 'all';
try {
  if (what === 'check') await check();
  else if (what === 'core') await core();
  else if (what === 'geo') await geo();
  else if (what === 'all') { await core(); await geo(); }
  else throw new Error(`Неизвестная команда: ${what}`);
} catch (error) {
  console.error('Ошибка: ' + error.message + (error.cause ? ` (${error.cause.message ?? error.cause})` : ''));
  process.exit(1);
}
