// Лицензии для экрана «О приложении»: src/licenses.json.
//   node scripts/licenses.mjs         — собрать заново (нужен интернет: тексты библиотек ядра)
//   node scripts/licenses.mjs check   — не появились ли новые библиотеки (без интернета)
// Запускать после смены ядра и новых зависимостей.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { unzip } from './lib-zip.mjs';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const target = path.join(root, 'src', 'licenses.json');
/** Архивы библиотек ядра большие: второй раз не скачиваем. */
const cache = path.join(root, 'node_modules', '.cache', 'licenses');
const at = (...p) => path.join(root, ...p);
/** Из «MIT OR Apache-2.0» берём ту, что левее в этом списке: одинаковые тексты не повторяются. */
const PREFER = ['Apache-2.0', 'MIT', 'BSD-3-Clause', 'BSD-2-Clause', 'ISC', 'Zlib', 'MPL-2.0', 'Unicode-3.0', 'CDLA-Permissive-2.0', 'OFL-1.1', '0BSD', 'BSL-1.0', 'CC0-1.0', 'Unlicense'];
const isLicense = (name) => /^(licen[cs]e|copying|unlicense|notice|ofl)/i.test(name);
const byName = (a, b) => (a.name.toLowerCase() < b.name.toLowerCase() ? -1 : 1);

function kindOf(text) {
  // Текст Unicode начинается так же, как MIT: проверяем раньше.
  if (/UNICODE LICENSE V3/i.test(text)) return 'Unicode-3.0';
  if (/Apache License/i.test(text) && /Version 2\.0/i.test(text)) return 'Apache-2.0';
  if (/Mozilla Public License/i.test(text)) return 'MPL-2.0';
  // После MPL: в её тексте LGPL тоже упомянута.
  // juju/ratelimit: LGPL с исключением, которое разрешает закрытые программы.
  if (/LESSER GENERAL PUBLIC LICENSE|LGPLv3/i.test(text)) return 'LGPL-3.0';
  if (/Boost Software License/i.test(text)) return 'BSL-1.0';
  if (/This is free and unencumbered software/i.test(text)) return 'Unlicense';
  if (/CC0 1\.0 Universal/i.test(text)) return 'CC0-1.0';
  if (/SIL OPEN FONT LICENSE/i.test(text)) return 'OFL-1.1';
  if (/Permission is hereby granted, free of charge/i.test(text)) return 'MIT';
  if (/Permission to use, copy, modify, and\/or distribute/i.test(text)) return 'ISC';
  if (/Redistribution and use in source and binary forms/i.test(text)) return /Neither the name/i.test(text) ? 'BSD-3-Clause' : 'BSD-2-Clause';
  if (/Community Data License Agreement/i.test(text)) return 'CDLA-Permissive-2.0';
  if (/provided 'as-is'/i.test(text)) return 'Zlib';
  return null;
}

/** `(MIT OR Apache-2.0) AND Unicode-3.0` → ['Apache-2.0', 'Unicode-3.0'] */
function choose(expression) {
  return (expression ?? '').replaceAll('/', ' OR ').split(/\s+AND\s+/).map((part) => {
    const options = part.replace(/[()]/g, '').split(/\s+OR\s+/).map((o) => o.replace(/\s+WITH\s+.*/, '').trim());
    return PREFER.find((id) => options.includes(id)) ?? options[0];
  });
}

const readDir = (dir) =>
  fs.readdirSync(dir, { withFileTypes: true }).filter((e) => e.isFile() && isLicense(e.name)).map((e) => fs.readFileSync(path.join(dir, e.name), 'utf8'));

/** Всё, что попадает в приложение на Rust: без зависимостей сборки и тестов. */
function crates() {
  const found = new Map();
  for (const platform of ['x86_64-pc-windows-msvc', 'aarch64-linux-android', 'armv7-linux-androideabi']) {
    const meta = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1', '--filter-platform', platform], { cwd: root, maxBuffer: 1 << 28 }));
    const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
    const queue = [...meta.workspace_members], seen = new Set(queue);
    while (queue.length) {
      for (const dep of nodes.get(queue.pop()).deps) {
        if (!dep.dep_kinds.some((k) => k.kind === null) || seen.has(dep.pkg)) continue;
        seen.add(dep.pkg);
        queue.push(dep.pkg);
      }
    }
    for (const p of meta.packages) {
      if (p.source && seen.has(p.id)) found.set(p.name, { name: p.name, license: p.license, dir: path.dirname(p.manifest_path), authors: p.authors });
    }
  }
  return [...found.values()];
}

/** Библиотеки интерфейса: зависимости из package.json и их зависимости. */
function packages() {
  const found = new Map();
  const visit = (name) => {
    if (found.has(name)) return;
    const dir = at('node_modules', name);
    const pkg = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8'));
    found.set(name, { name, license: pkg.license, dir, authors: [] });
    Object.keys(pkg.dependencies ?? {}).forEach(visit);
  };
  Object.keys(JSON.parse(fs.readFileSync(at('package.json'), 'utf8')).dependencies).forEach(visit);
  return [...found.values()];
}

/** Go записывает в программу список библиотек, из которых она собрана. */
function modules() {
  const found = new Map();
  for (const file of ['xray.exe', 'libXray.dll']) {
    const text = fs.readFileSync(at('core', 'bin', 'windows', file)).toString('latin1');
    for (const [, name, version] of text.matchAll(/\n(?:dep|=>)\t([a-z0-9][\w./-]*\.[\w./-]+)\t(v\d[\w.+-]*)/g)) found.set(name, { name, version });
  }
  if (found.size < 20) throw new Error('не нашёлся список библиотек ядра');
  return [...found.values()];
}

async function moduleTexts({ name, version }) {
  const saved = path.join(cache, `${name}@${version}.json`.replaceAll('/', '_'));
  if (fs.existsSync(saved)) return JSON.parse(fs.readFileSync(saved, 'utf8'));
  const lower = (s) => s.replace(/[A-Z]/g, (c) => `!${c.toLowerCase()}`);
  const url = `https://proxy.golang.org/${lower(name)}/@v/${lower(version)}.zip`;
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${url}: ${res.status}`);
  const prefix = `${name}@${version}/`;
  const files = unzip(Buffer.from(await res.arrayBuffer()), (f) => f.startsWith(prefix) && isLicense(f.slice(prefix.length)));
  const texts = Object.values(files).map((b) => b.toString('utf8'));
  fs.mkdirSync(cache, { recursive: true });
  fs.writeFileSync(saved, JSON.stringify(texts));
  return texts;
}

const text = async (url) => {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${url}: ${res.status}`);
  return res.text();
};

const groups = new Map();
const squash = (s) => s.toLowerCase().replace(/[^a-z0-9]+/g, ' ').trim();

/** Строки с авторами — отдельно, а сам текст лицензии у многих библиотек один. */
function add(name, id, full, authors = []) {
  if (!groups.has(id)) groups.set(id, { items: new Map(), texts: new Map() });
  const group = groups.get(id);
  const lines = full.replaceAll('\r\n', '\n').split('\n');
  const isCopyright = (l) => /^\s*(copyright\b.*(\d{4}|\(c\)|©)|©)/i.test(l) && !/copyright (notice|holder|owner)/i.test(l);
  const copyright = id === 'Apache-2.0' ? [] : lines.filter(isCopyright).map((l) => l.trim());
  const item = group.items.get(name) ?? new Set();
  (copyright.length ? copyright : authors.map((a) => a.replace(/\s*<[^>]*>/, ''))).forEach((c) => item.add(c));
  group.items.set(name, item);
  const body = lines.filter((l) => !isCopyright(l) && !/^\s*(the )?(mit|isc|bsd)( \S+)? license( \(\w+\))?\s*$/i.test(l)).join('\n').trim();
  const key = id === 'Apache-2.0' || id === 'MPL-2.0' ? id : squash(body);
  if (body && !group.texts.has(key)) group.texts.set(key, body);
}

function addAll(lib, texts) {
  const ids = lib.license ? choose(lib.license) : [...new Set(texts.map(kindOf).filter(Boolean))];
  if (!ids.length) throw new Error(`${lib.name}: лицензия не определилась`);
  for (const id of ids) {
    const fit = texts.filter((t) => kindOf(t) === id);
    if (fit.length) fit.forEach((t) => add(lib.name, id, t, lib.authors));
    else add(lib.name, id, '', lib.authors ?? []);
  }
}

function names() {
  return [...crates(), ...packages(), ...modules()].map((l) => l.name);
}

if (process.argv[2] === 'check') {
  const known = new Set(JSON.parse(fs.readFileSync(target, 'utf8')).flatMap((g) => g.items.map((i) => i.name)));
  const missing = names().filter((n) => !known.has(n));
  if (missing.length) {
    console.error(`Нет в src/licenses.json: ${missing.join(', ')}\nСобрать заново: node scripts/licenses.mjs`);
    process.exit(1);
  }
  console.log(`Лицензии: ${known.size} библиотек на месте`);
} else {
  const file = (...p) => fs.readFileSync(at(...p), 'utf8');
  add('Xray-core', 'MPL-2.0', file('core', 'bin', 'windows', 'LICENSE-Xray.txt'));
  add('Wintun', 'Wintun', file('core', 'bin', 'windows', 'LICENSE-Wintun.txt'));
  add('flag-icons', 'MIT', file('assets', 'flags', 'LICENSE.txt'));
  const [libxray, geosite, onest, mono, go, domains, icons] = await Promise.all([
    'https://raw.githubusercontent.com/XTLS/libXray/main/LICENSE',
    'https://raw.githubusercontent.com/anotherboringhuman/roscomvpn-geosite/HEAD/LICENSE',
    'https://raw.githubusercontent.com/google/fonts/main/ofl/onest/OFL.txt',
    'https://raw.githubusercontent.com/JetBrains/JetBrainsMono/master/OFL.txt',
    'https://raw.githubusercontent.com/golang/go/master/LICENSE',
    'https://raw.githubusercontent.com/v2fly/domain-list-community/master/LICENSE',
    'https://raw.githubusercontent.com/simple-icons/simple-icons/develop/LICENSE.md',
  ].map(text));
  for (const [name, t] of [['libXray', libxray], ['roscomvpn-geosite', geosite], ['Onest', onest], ['JetBrains Mono', mono], ['Go', go], ['domain-list-community', domains]]) add(name, kindOf(t), t);
  add('Simple Icons', 'CC0-1.0', icons);
  // Файла лицензии в хранилище нет: MIT назвал сам автор (docs/core.md). Текст — общий для группы.
  add('roscomvpn-geoip', 'MIT', '');
  for (const lib of [...crates(), ...packages()]) addAll(lib, readDir(lib.dir));
  const mods = modules();
  (await Promise.all(mods.map(moduleTexts))).forEach((texts, i) => addAll(mods[i], texts));
  for (const name of ['AndroidX', 'Kotlin']) add(name, 'Apache-2.0', '');
  const out = [...groups].map(([id, g]) => ({
    id,
    items: [...g.items].map(([name, c]) => ({ name, copyright: [...c].join('; ') })).sort(byName),
    texts: [...g.texts.values()],
  })).sort((a, b) => b.items.length - a.items.length);
  for (const g of out) {
    console.log(`${g.id}: ${g.items.length} библиотек, текстов ${g.texts.length}`);
    if (!g.texts.length) throw new Error(`${g.id}: нет текста лицензии (${g.items.map((i) => i.name).join(', ')})`);
  }
  fs.writeFileSync(target, `${JSON.stringify(out, null, 1)}\n`);
  console.log(`✔ src/licenses.json, ${(fs.statSync(target).size / 1024).toFixed(0)} КБ`);
}
