// Тесты Kotlin-части (plugins/abs-vpn/android): машина состояний процесса VPN повторяет Rust.
// Запускается из `npm run check`. Нужен Android SDK и проект Gradle, который создаёт Tauri.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { androidEnv } from './android.mjs';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const project = path.join(root, 'src-tauri/gen/android');
if (!fs.existsSync(path.join(project, 'tauri.settings.gradle'))) {
  console.warn('⚠ Тесты Kotlin ПРОПУЩЕНЫ: проект Gradle ещё не создан. Он появится после первой сборки под Android (npm run build:android).');
  process.exit(0);
}
const gradlew = path.join(project, process.platform === 'win32' ? 'gradlew.bat' : 'gradlew');
const { status } = spawnSync(`"${gradlew}" :tauri-plugin-abs-vpn:testDebugUnitTest --console=plain -q`, {
  cwd: project,
  stdio: 'inherit',
  shell: true,
  env: androidEnv(),
});
if (status === 0) {
  const dir = path.join(root, 'plugins/abs-vpn/android/build/test-results/testDebugUnitTest');
  const reports = fs.existsSync(dir) ? fs.readdirSync(dir).filter((f) => f.endsWith('.xml')) : [];
  const count = reports
    .map((f) => Number(/tests="(\d+)"/.exec(fs.readFileSync(path.join(dir, f), 'utf8'))?.[1] ?? 0))
    .reduce((a, b) => a + b, 0);
  console.log(`Тесты Kotlin: ${count} прошло`);
}
process.exit(status ?? 1);
