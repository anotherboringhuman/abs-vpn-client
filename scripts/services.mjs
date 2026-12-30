// Сервисы вкладки «Сайты»: домены и значки по списку из config/services.json.
//   node scripts/services.mjs         — собрать заново (нужен интернет)
//   node scripts/services.mjs check   — всё ли собрано по нынешнему списку (без интернета)
// Запускать после правки config/services.json. Домены — из v2fly/domain-list-community (MIT)
// на указанном там коммите, значки — из Simple Icons (CC0). Значок `own` нарисован нами:
// файл assets/services/<id>.svg скрипт не трогает.
//
// Получается crates/abs-core/data/services.txt: строка `@сервис`, под ней его домены.
// `имя` — домен со всеми поддоменами, `=имя` — только он сам, `~…` — регулярное выражение,
// `*…` — часть имени.
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { gunzipSync } from 'node:zlib';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const at = (...p) => path.join(root, ...p);
const LIST = at('crates', 'abs-core', 'data', 'services.txt');
const ICONS = at('assets', 'services');
const cache = at('node_modules', '.cache', 'services');

const text = fs.readFileSync(at('config', 'services.json'), 'utf8');
const config = JSON.parse(text);
const services = config.groups.flatMap((g) => g.services);
/** Отпечаток списка: по нему видно, что файлы собраны для него. Концы строк в Windows другие. */
const mark = createHash('sha256').update(text.replaceAll('\r', '')).digest('hex').slice(0, 16);

async function download(url, name) {
  const file = path.join(cache, name);
  if (!fs.existsSync(file)) {
    const get = async () => {
      const response = await fetch(url);
      if (!response.ok) throw new Error(`${url}: ${response.status}`);
      return Buffer.from(await response.arrayBuffer());
    };
    // Обрывы связи на больших архивах бывают: пробуем ещё дважды.
    const data = await get().catch(get).catch(get);
    fs.mkdirSync(cache, { recursive: true });
    fs.writeFileSync(file, data);
  }
  return fs.readFileSync(file);
}

/** Файлы из `.tar.gz` в памяти: на диск ничего не распаковываем. */
function untar(data) {
  const tar = gunzipSync(data);
  const files = new Map();
  for (let i = 0; i + 512 <= tar.length; ) {
    const field = (from, to) => tar.toString('utf8', i + from, i + to).replace(/\0.*$/s, '');
    const size = parseInt(field(124, 136).trim() || '0', 8);
    const name = [field(345, 500), field(0, 100)].filter(Boolean).join('/');
    if (field(156, 157) === '0') files.set(name.slice(name.indexOf('/') + 1), tar.subarray(i + 512, i + 512 + size));
    i += 512 + Math.ceil(size / 512) * 512;
  }
  return files;
}

// ------------------------------------------------------------ домены

function domains(files) {
  /** Правила файла вместе с вложенными. */
  const read = (name, without, seen = new Set()) => {
    if (seen.has(name)) return [];
    seen.add(name);
    const file = files.get(`data/${name}`);
    if (!file) throw new Error(`нет списка ${name}`);
    return file.toString('utf8').split('\n').flatMap((line) => {
      const [rule, ...attributes] = line.replace(/#.*/, '').trim().split(/\s+/);
      if (!rule) return [];
      const marks = attributes.filter((a) => a.startsWith('@'));
      if (rule.startsWith('include:')) {
        if (marks.length) throw new Error(`${name}: include с условием не поддержан: ${line}`);
        const inner = rule.slice(8);
        return without.includes(inner) ? [] : read(inner, without, seen);
      }
      // Рекламу и так блокируют правила владельца.
      return marks.includes('@ads') ? [] : [rule.replace(/^domain:/, '').replace(/^full:/, '=').replace(/^regexp:/, '~').replace(/^keyword:/, '*')];
    });
  };
  const lists = new Map(services.map((s) => {
    const rules = new Set(s.lists.flatMap((name) => read(name, s.without ?? [])));
    for (const name of s.drop ?? []) if (!rules.delete(name)) throw new Error(`${s.id}: в списке нет ${name}`);
    return [s.id, rules];
  }));
  // Сервис, который целиком внутри другого (YouTube внутри Google), — отдельная строка на экране,
  // поэтому из большого списка он убирается.
  const whole = new Map([...lists].map(([id, rules]) => [id, new Set(rules)]));
  const inside = (small, big) => [...whole.get(small)].every((r) => whole.get(big).has(r)) && whole.get(small).size < whole.get(big).size;
  for (const big of services) {
    const inner = services.filter((s) => s !== big && inside(s.id, big.id)).map((s) => s.id);
    for (const id of inner) for (const rule of whole.get(id)) lists.get(big.id).delete(rule);
    const direct = inner.filter((id) => !inner.some((other) => other !== id && inside(id, other)));
    if ([...direct].sort().join() !== [...(big.apart ?? [])].sort().join()) throw new Error(`${big.id}: в config/services.json нужно "apart": ${JSON.stringify(direct)}`);
  }
  for (const [id, rules] of lists) if (!rules.size) throw new Error(`${id}: пустой список`);
  /** Домен, который уже накрыт родителем из того же списка, ничего не добавляет. */
  const short = (rules) => [...rules].filter((rule) => {
    if (/^[~*]/.test(rule)) return true;
    const parts = rule.replace(/^=/, '').split('.');
    return !parts.some((_, i) => (i > 0 || rule.startsWith('=')) && rules.has(parts.slice(i).join('.')));
  });
  return [`# ${mark}`, ...[...lists].flatMap(([id, rules]) => [`@${id}`, ...short(rules).sort()])].join('\n') + '\n';
}

// ------------------------------------------------------------ значки

/** Яркость цвета по WCAG: на светлом фоне белый знак не виден. */
function light(hex) {
  const [r, g, b] = [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255).map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.6;
}

async function icons() {
  const [, latest] = config.source.icons.split('@');
  const packs = new Map();
  const pack = async (version) => {
    if (!packs.has(version)) {
      const files = untar(await download(`https://registry.npmjs.org/simple-icons/-/simple-icons-${version}.tgz`, `simple-icons-${version}.tgz`));
      const data = JSON.parse((files.get('data/simple-icons.json') ?? files.get('_data/simple-icons.json')).toString('utf8'));
      packs.set(version, { files, list: Array.isArray(data) ? data : data.icons });
    }
    return packs.get(version);
  };
  fs.mkdirSync(ICONS, { recursive: true });
  for (const service of services.filter((s) => s.icon !== 'own')) {
    const [slug, version = latest] = service.icon.split('@');
    const { files, list } = await pack(version);
    const svg = files.get(`icons/${slug}.svg`)?.toString('utf8');
    const shape = svg && / d="([^"]+)"/.exec(svg)?.[1];
    const title = svg && /<title>([^<]+)</.exec(svg)?.[1].replaceAll('&amp;', '&');
    const color = service.color ?? list.find((i) => i.slug === slug || i.title === title)?.hex;
    if (!shape || !color) throw new Error(`${service.id}: нет значка ${slug} в Simple Icons ${version}`);
    const sign = light(color) ? '#000' : '#fff';
    // Знак из букв мельче обычного: такому отдаём почти всю ширину.
    const place = service.wide ? 'translate(2.6 2.6) scale(.95)' : 'translate(5.5 5.5) scale(.7083)';
    fs.writeFileSync(path.join(ICONS, `${service.id}.svg`),
      `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 28 28"><path fill="#${color.toLowerCase()}" d="M0 0h28v28H0z"/><path fill="${sign}" transform="${place}" d="${shape}"/></svg>\n`);
  }
}

function check() {
  const problems = [];
  const list = fs.existsSync(LIST) ? fs.readFileSync(LIST, 'utf8') : '';
  if (!list.startsWith(`# ${mark}`)) problems.push('домены собраны для другого config/services.json: запустите node scripts/services.mjs');
  const files = new Set(fs.existsSync(ICONS) ? fs.readdirSync(ICONS).filter((f) => f.endsWith('.svg')) : []);
  for (const { id } of services) if (!files.delete(`${id}.svg`)) problems.push(`нет значка ${id}`);
  for (const file of files) problems.push(`лишний значок ${file}`);
  if (new Set(services.map((s) => s.id)).size !== services.length) problems.push('одинаковые id');
  return problems;
}

if (process.argv[2] !== 'check') {
  const [repo, commit] = config.source.domains.split('@');
  fs.mkdirSync(path.dirname(LIST), { recursive: true });
  fs.writeFileSync(LIST, domains(untar(await download(`https://codeload.github.com/${repo}/tar.gz/${commit}`, `domains-${commit}.tgz`))));
  await icons();
}
const problems = check();
for (const problem of problems) console.error(problem);
if (problems.length) process.exit(1);
console.log(`Сервисов: ${services.length}, список доменов ${Math.round(fs.statSync(LIST).size / 1024)} КБ`);
