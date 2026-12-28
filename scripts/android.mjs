// Запуск `tauri android …` с окружением, в котором Gradle работает на этом компьютере.
//   node scripts/android.mjs dev            то же, что npm run app:android
//   node scripts/android.mjs build --apk    (так вызывает scripts/build.mjs)
//
// Зачем: служебный процесс Gradle открывает внутренний канал через файл во временной папке.
// На части компьютеров с папкой по умолчанию это падает с «Unable to establish loopback
// connection». Своя папка в ~/.abs-vpn/tmp это лечит.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export function androidEnv() {
  const tmp = path.join(os.homedir(), '.abs-vpn', 'tmp');
  fs.mkdirSync(tmp, { recursive: true });
  const option = `-Djdk.net.unixdomain.tmpdir=${tmp}`;
  const current = process.env.JAVA_TOOL_OPTIONS ?? '';
  return { ...process.env, JAVA_TOOL_OPTIONS: current.includes(option) ? current : `${current} ${option}`.trim() };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
  const args = process.argv.slice(2).map((a) => (/[\s"]/.test(a) ? `"${a.replaceAll('"', '\\"')}"` : a));
  const { status } = spawnSync(`npx tauri android ${args.join(' ')}`, { cwd: root, stdio: 'inherit', shell: true, env: androidEnv() });
  process.exit(status ?? 1);
}
