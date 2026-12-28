// Проверяет, что в src/locales/ru.json и en.json одинаковые ключи и нет пустых строк.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const dir = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'src', 'locales');
const locales = ['ru', 'en'];

function keys(node, prefix = '') {
  return Object.entries(node).flatMap(([key, value]) => {
    const full = prefix ? `${prefix}.${key}` : key;
    if (typeof value === 'string') return value.trim() ? [full] : [`${full} (пусто)`];
    if (value && typeof value === 'object') return keys(value, full);
    return [`${full} (не строка)`];
  });
}

const sets = Object.fromEntries(
  locales.map((l) => [l, new Set(keys(JSON.parse(fs.readFileSync(path.join(dir, `${l}.json`), 'utf8'))))]),
);
const problems = [];
for (const a of locales) {
  for (const key of sets[a]) {
    if (key.includes(' (')) problems.push(`${a}.json: ${key}`);
    for (const b of locales) if (b !== a && !sets[b].has(key) && !key.includes(' (')) problems.push(`${b}.json: нет ключа ${key}`);
  }
}
if (problems.length) {
  console.error(`Локали расходятся:\n  ${problems.join('\n  ')}`);
  process.exit(1);
}
console.log(`Локали: ${sets.ru.size} ключей, ru и en совпадают`);
