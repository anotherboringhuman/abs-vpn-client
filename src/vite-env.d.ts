/// <reference types="vite/client" />

/** Версия из package.json, подставляется при сборке. */
declare const __APP_VERSION__: string;
/** Версия Xray из core/versions.json. */
declare const __CORE_VERSION__: string;
/** Тестовая сборка (не ABS_RELEASE=1): есть панель разработчика. */
declare const __TEST_BUILD__: boolean;
