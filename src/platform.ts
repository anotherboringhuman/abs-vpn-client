// Отличия платформ для интерфейса: ссылки, буфер, системные отступы и цвет значков Android.
import { listen, TauriEvent } from '@tauri-apps/api/event';
import { readText } from '@tauri-apps/plugin-clipboard-manager';
import { openUrl as tauriOpenUrl } from '@tauri-apps/plugin-opener';

export type Platform = 'windows' | 'android';

/** Мост в MainActivity.kt (`AbsAndroid`): отступы системных панелей, их цвет, снимок в списке недавних. */
interface AndroidBridge {
  insets(): string;
  setLightBars(light: boolean): void;
  openVpnSettings(): void;
  setKeyOnScreen(shown: boolean): void;
}

declare global {
  interface Window {
    AbsAndroid?: AndroidBridge;
    __TAURI_INTERNALS__?: unknown;
  }
}

export const isTauri = typeof window !== 'undefined' && window.__TAURI_INTERNALS__ !== undefined;

/**
 * Платформа. В приложении — по системе. В браузере (npm run dev) — по ширине окна:
 * узкое окно показывает телефон, чтобы сверять экраны с макетом.
 */
export function detectPlatform(): Platform {
  if (/Android/i.test(navigator.userAgent)) return 'android';
  if (!isTauri && window.innerWidth < 640) return 'android';
  return 'windows';
}

export async function openUrl(url: string): Promise<void> {
  if (isTauri) {
    await tauriOpenUrl(url);
    return;
  }
  window.open(url, '_blank', 'noopener,noreferrer');
}

/** Текст из буфера; null — прочитать не дали. В приложении — системный буфер через Tauri: WebView Android сам не читает. */
export async function readClipboard(): Promise<string | null> {
  try {
    if (isTauri) return await readText();
    return await navigator.clipboard.readText();
  } catch {
    return null;
  }
}

/** Системные настройки VPN на Android: там включается «Блокировать соединения без VPN». */
export function openAndroidVpnSettings(): boolean {
  if (!window.AbsAndroid) return false;
  window.AbsAndroid.openVpnSettings();
  return true;
}

/**
 * Отступы под системные панели. CSS берёт max(env(safe-area-inset-*), --android-inset-*):
 * старые WebView не знают про env() в режиме edge-to-edge, поэтому отступы присылает и Activity.
 * Клавиатура ложится поверх страницы, и окну, прижатому к низу экрана, нужна её высота.
 * В браузере `?insets=32,24` имитирует телефон из макета (32 сверху, 24 снизу).
 */
export function watchInsets(): void {
  const root = document.documentElement;
  const apply = (top: number, bottom: number, left = 0, right = 0) => {
    root.style.setProperty('--android-inset-top', `${top}px`);
    root.style.setProperty('--android-inset-bottom', `${bottom}px`);
    root.style.setProperty('--android-inset-left', `${left}px`);
    root.style.setProperty('--android-inset-right', `${right}px`);
  };
  const bridge = window.AbsAndroid;
  if (bridge) {
    const pull = () => {
      try {
        const v = JSON.parse(bridge.insets()) as { top: number; bottom: number; left: number; right: number; keyboard?: number };
        apply(v.top, v.bottom, v.left, v.right);
        root.style.setProperty('--android-keyboard', `${v.keyboard ?? 0}px`);
      } catch {
        // Отступы не пришли: остаётся env().
      }
    };
    pull();
    window.addEventListener('abs-insets', pull);
    return;
  }
  const fake = new URLSearchParams(window.location.search).get('insets');
  if (fake) {
    const [top = 0, bottom = 0] = fake.split(',').map(Number);
    apply(top, bottom);
  }
}

/**
 * Во сколько раз система увеличила шрифт. WebView умножает размер текста сам и нигде об этом
 * не сообщает, а холст рисует без увеличения: сравниваем ширину одной и той же строки.
 */
function textScale(): number {
  const fake = isTauri ? null : new URLSearchParams(window.location.search).get('text');
  if (fake) return Number(fake) || 1;
  const sample = 'HHHHHHHHHH';
  const probe = document.createElement('span');
  probe.textContent = sample;
  Object.assign(probe.style, { position: 'absolute', visibility: 'hidden', whiteSpace: 'nowrap', font: '100px sans-serif' });
  document.body.append(probe);
  const real = probe.getBoundingClientRect().width;
  probe.remove();
  const canvas = document.createElement('canvas').getContext('2d');
  if (!canvas) return 1;
  canvas.font = '100px sans-serif';
  const plain = canvas.measureText(sample).width;
  return plain > 0 && real > 0 ? Math.round((real / plain) * 100) / 100 : 1;
}

/** Уже этой ширины (в пересчёте на обычный шрифт) строки с кнопками не помещаются в один ряд. */
const TIGHT = 345;

/** Крупный шрифт в настройках системы или узкий экран: включает раскладку `data-tight` в App.css. */
export function watchTextSize(): void {
  const root = document.documentElement;
  const apply = () => {
    const scale = textScale();
    root.style.setProperty('--text-scale', String(scale));
    root.toggleAttribute('data-tight', window.innerWidth / scale < TIGHT);
  };
  apply();
  window.addEventListener('resize', apply);
}

const ARROWS = ['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End'];

/**
 * Рамка вокруг выделенной кнопки видна, только когда человек ходит по экрану клавишами: Tab
 * или стрелки включают `data-keyboard` (App.css), мышь и касание выключают. Сам браузер показывает её
 * и после любой другой клавиши: например, приложение запустили клавишей Enter из меню «Пуск».
 */
export function watchKeyboard(): void {
  const root = document.documentElement;
  window.addEventListener(
    'keydown',
    (e) => {
      if (e.ctrlKey || e.altKey || e.metaKey) return;
      // В поле стрелки двигают курсор, а не выделение.
      const arrow = ARROWS.includes(e.key) && !(e.target instanceof HTMLInputElement);
      if (e.key === 'Tab' || arrow) root.toggleAttribute('data-keyboard', true);
    },
    true,
  );
  const off = () => {
    root.toggleAttribute('data-keyboard', false);
  };
  window.addEventListener('pointerdown', off, true);
  if (!isTauri) return;
  // Крестик прячет окно в трей, а страница живёт дальше. Откроют снова — ничего не выделено.
  // Поле ввода не трогаем: человек мог уйти за ключом.
  void listen(TauriEvent.WINDOW_CLOSE_REQUESTED, () => {
    off();
    const active = document.activeElement;
    if (active instanceof HTMLElement && !(active instanceof HTMLInputElement)) active.blur();
  });
}

/** Ключ виден целиком: Android не показывает снимок экрана в списке недавних приложений (Android 13+). */
export function setKeyOnScreen(shown: boolean): void {
  window.AbsAndroid?.setKeyOnScreen(shown);
}

/** Светлая тема — тёмные значки в строке состояния Android, и наоборот. */
export function setSystemBars(light: boolean): void {
  window.AbsAndroid?.setLightBars(light);
}
