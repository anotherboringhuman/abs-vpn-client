// Иконки приложения из assets/logo. Запускать вручную, когда меняется рисунок: node scripts/icons.mjs
// Все размеры делает `tauri icon`, а icon.ico собираем сами: в мелких размерах знак крупнее
// (app-icon-small.svg), в 16 и 20 ещё крупнее и подогнан под пиксели (app-icon-tiny.svg).
// У каждого масштаба Windows есть своя картинка — сжимать чужую не нужно.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
/** Заголовок окна и трей — 16, 20, 24, 28, 32 (масштаб 100–200%), панель задач — 24–64, проводник — до 256. */
const TINY = [16, 20];
const SMALL = [24, 28, 32];
const LARGE = [40, 48, 64, 128, 256];

function tauriIcon(args) {
  const { status } = spawnSync(`npx tauri icon ${args}`, { cwd: root, stdio: ['ignore', 'ignore', 'inherit'], shell: true });
  if (status !== 0) throw new Error(`tauri icon ${args}`);
}

/** ICO из готовых PNG: заголовок, таблица размеров, картинки. */
function ico(images) {
  const head = Buffer.alloc(6 + 16 * images.length);
  head.writeUInt16LE(1, 2);
  head.writeUInt16LE(images.length, 4);
  let offset = head.length;
  images.forEach(({ size, data }, i) => {
    const at = 6 + 16 * i;
    head[at] = size % 256;
    head[at + 1] = size % 256;
    head.writeUInt16LE(1, at + 4);
    head.writeUInt16LE(32, at + 6);
    head.writeUInt32LE(data.length, at + 8);
    head.writeUInt32LE(offset, at + 12);
    offset += data.length;
  });
  return Buffer.concat([head, ...images.map((i) => i.data)]);
}

const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'abs-icons-'));
try {
  tauriIcon('src-tauri/app-icon.json');
  // Картинки для магазина Windows, iOS и macOS нам не нужны.
  const icons = path.join(root, 'src-tauri', 'icons');
  for (const name of fs.readdirSync(icons)) {
    if (/^(Square.*|StoreLogo)\.png$|^icon\.icns$|^ios$/.test(name)) fs.rmSync(path.join(icons, name), { recursive: true });
  }
  const images = [];
  for (const [file, sizes] of [['app-icon-tiny.svg', TINY], ['app-icon-small.svg', SMALL], ['app-icon.svg', LARGE]]) {
    tauriIcon(`assets/logo/${file} -o "${temp}" ${sizes.map((s) => `-p ${s}`).join(' ')}`);
    for (const size of sizes) images.push({ size, data: fs.readFileSync(path.join(temp, `${size}x${size}.png`)) });
  }
  fs.writeFileSync(path.join(root, 'src-tauri', 'icons', 'icon.ico'), ico(images));
  console.log(`✔ icon.ico: ${images.map((i) => i.size).join(', ')}`);
} finally {
  fs.rmSync(temp, { recursive: true, force: true });
}
