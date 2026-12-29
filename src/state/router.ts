// Переходы между экранами через историю браузера: так кнопка «Назад» на Android
// работает сама (WebView идёт назад по истории), а на главной сворачивает приложение.
// Глубина истории не больше двух: Главная → раздел → «Заменить ключ», «Приложения», «Внешний вид»,
// подсказка про Kill Switch или «О приложении».
// На ПК «Приложения» — сам раздел: у него своя вкладка.
import { createContext, useCallback, useContext, useEffect, useRef, useState } from 'react';
import { detectPlatform } from '../platform';

export type Screen = 'home' | 'servers' | 'settings' | 'key' | 'apps' | 'killSwitch' | 'about' | 'appearance';

/** Открываются поверх раздела: «Назад» возвращает в него, а не на главную. */
const NESTED: readonly Screen[] = ['key', 'killSwitch', 'about', 'appearance'];

function nested(screen: Screen): boolean {
  return NESTED.includes(screen) || (screen === 'apps' && detectPlatform() === 'android');
}

interface Entry {
  screen: Screen;
  depth: number;
}

function current(): Entry {
  const state = history.state as Partial<Entry> | null;
  return state?.screen ? { screen: state.screen, depth: state.depth ?? 0 } : { screen: 'home', depth: 0 };
}

export interface Router {
  screen: Screen;
  go: (screen: Screen) => void;
  back: () => void;
}

export function useHistoryRouter(): Router {
  const [screen, setScreen] = useState<Screen>(() => {
    history.replaceState({ screen: 'home', depth: 0 } satisfies Entry, '');
    return 'home';
  });

  /** Раздел, куда идём с экрана поверх раздела: сначала уходим с самого экрана. */
  const goal = useRef<Screen | null>(null);
  useEffect(() => {
    const onPop = () => {
      const { screen: shown, depth } = current();
      const next = goal.current ?? shown;
      goal.current = null;
      if (next !== shown) history.replaceState({ screen: next, depth } satisfies Entry, '');
      setScreen(next);
    };
    window.addEventListener('popstate', onPop);
    return () => {
      window.removeEventListener('popstate', onPop);
    };
  }, []);

  const go = useCallback((next: Screen) => {
    const cur = current();
    if (next === cur.screen) return;
    if (next === 'home') {
      if (cur.depth > 0) history.go(-cur.depth);
      return;
    }
    if (nested(cur.screen) && !nested(next) && cur.depth > 1) {
      goal.current = next;
      history.back();
      return;
    }
    if (cur.depth === 0 || nested(next)) {
      history.pushState({ screen: next, depth: cur.depth + 1 } satisfies Entry, '');
    } else {
      history.replaceState({ screen: next, depth: cur.depth } satisfies Entry, '');
    }
    setScreen(next);
  }, []);

  const back = useCallback(() => {
    if (current().depth > 0) history.back();
  }, []);

  return { screen, go, back };
}

export const RouterContext = createContext<Router>({ screen: 'home', go: () => undefined, back: () => undefined });

export function useRouter(): Router {
  return useContext(RouterContext);
}
