// npm run check: всё, что должно быть зелёным перед коммитом. Останавливается на первой ошибке.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const steps = [
  ['Ключи локалей', 'node scripts/check-locales.mjs'],
  ['Лицензии библиотек', 'node scripts/licenses.mjs check'],
  ['Домены и значки сервисов', 'node scripts/services.mjs check'],
  ['Правка ядра', 'node scripts/core-check.mjs'],
  ['Линтер TypeScript', 'npx eslint .'],
  ['Типы TypeScript', 'npx tsc -b'],
  ['Тесты TypeScript', 'npx vitest run'],
  // Rust-оболочке нужен собранный интерфейс в dist/.
  ['Сборка интерфейса', 'npx vite build --logLevel warn'],
  ['Формат Rust', 'cargo fmt --all --check'],
  ['Линтер Rust', 'cargo clippy --workspace --all-targets --quiet -- -D warnings'],
  ['Тесты Rust', 'cargo test --workspace --quiet'],
  ['Тесты Kotlin', 'node scripts/kotlin-test.mjs'],
];

// Тестам подготовки конфига и службы нужны настоящее ядро и геобазы.
if (!fs.existsSync(path.join(root, 'core/bin/windows/xray.exe')) || !fs.existsSync(path.join(root, 'core/geo/geoip.dat'))) {
  steps.unshift(['Ядро и геобазы', 'node scripts/fetch.mjs']);
}

const started = Date.now();
for (const [name, command] of steps) {
  console.log(`\n▶ ${name}: ${command}`);
  const { status } = spawnSync(command, { cwd: root, stdio: 'inherit', shell: true });
  if (status !== 0) {
    console.error(`\n✖ Не прошло: ${name}`);
    process.exit(status ?? 1);
  }
}
console.log(`\n✔ Всё зелёное (${Math.round((Date.now() - started) / 1000)} с)`);
