import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';
import pkg from './package.json' with { type: 'json' };
import versions from './core/versions.json' with { type: 'json' };

// Адрес dev-сервера для `tauri android dev` задаёт сам Tauri.
const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [react()],
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version),
    __CORE_VERSION__: JSON.stringify(versions.xray.version),
    // Панель разработчика есть во всех сборках, кроме настоящего релиза (ABS_RELEASE=1).
    __TEST_BUILD__: JSON.stringify(process.env.ABS_RELEASE !== '1'),
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    ...(host ? { ws: { protocol: 'ws', host, port: 1421 } } : {}),
    watch: { ignored: ['**/src-tauri/**', '**/target/**', '**/core/**'] },
  },
  build: {
    // Старые WebView на Android: без новинок синтаксиса.
    target: ['chrome87', 'edge88', 'safari14'],
  },
  test: {
    // Палитры проверяются прямо из файла стилей: без этого Vitest отдаёт его пустым.
    css: true,
    include: ['src/**/*.test.ts', 'src/**/*.test.tsx', 'scripts/**/*.test.mjs'],
  },
});
