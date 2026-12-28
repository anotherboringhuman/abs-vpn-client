// Корень интерфейса: язык, тема, вид (телефон или ПК), переходы, панель разработчика.
import { useCallback, useEffect, useMemo, useRef, useState, type ReactElement } from 'react';
import { detectLocale, I18nContext, makeI18n } from './i18n';
import { detectPlatform, setSystemBars } from './platform';
import { AboutScreen } from './screens/AboutScreen';
import { AppsScreen } from './screens/AppsScreen';
import { HomeScreen } from './screens/HomeScreen';
import { KeyScreen, type KeyLink } from './screens/KeyScreen';
import { KillSwitchScreen } from './screens/KillSwitchScreen';
import { ServersScreen } from './screens/ServersScreen';
import { SettingsScreen } from './screens/SettingsScreen';
import { DevPanel } from './shell/DevPanel';
import { DesktopShell, PhoneShell, tabsFor } from './shell/Shell';
import { LayoutContext, useNarrow, type Layout } from './state/hooks';
import { RouterContext, useHistoryRouter } from './state/router';
import { useClient, useSnapshot, VpnContext } from './vpn/context';
import type { MockControls } from './vpn/mock';
import type { Theme, VpnClient } from './vpn/types';

function useDarkSystem(): boolean {
  const [dark, setDark] = useState(() => window.matchMedia('(prefers-color-scheme: dark)').matches);
  useEffect(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = () => {
      setDark(mq.matches);
    };
    mq.addEventListener('change', onChange);
    return () => {
      mq.removeEventListener('change', onChange);
    };
  }, []);
  return dark;
}

function useApplyTheme(theme: Theme) {
  const systemDark = useDarkSystem();
  const resolved = theme === 'system' ? (systemDark ? 'dark' : 'light') : theme;
  useEffect(() => {
    document.documentElement.dataset.theme = resolved;
    document.documentElement.style.colorScheme = resolved;
    setSystemBars(resolved === 'light');
  }, [resolved]);
}

function Screens({ dev }: { dev: MockControls | null }): ReactElement {
  const snap = useSnapshot();
  const router = useHistoryRouter();
  const narrow = useNarrow();
  const layout = useMemo<Layout>(() => ({ kind: narrow ? 'phone' : 'desktop', platform: detectPlatform() }), [narrow]);
  const [devOpen, setDevOpen] = useState(false);
  const openDev = useCallback(() => {
    if (dev && __TEST_BUILD__) setDevOpen(true);
  }, [dev]);
  const closeDev = useCallback(() => {
    setDevOpen(false);
  }, []);
  const { go } = router;
  const client = useClient();

  // Ссылка absvpn:// из бота: ключ сразу в поле. Ключа ещё нет — проверяем сами;
  // ключ уже есть — открываем «Заменить ключ», и человек подтверждает замену.
  const [link, setLink] = useState<KeyLink | null>(null);
  const clearLink = useCallback(() => {
    setLink(null);
  }, []);
  const hasKey = useRef(snap.key !== null);
  useEffect(() => {
    hasKey.current = snap.key !== null;
  }, [snap.key]);
  useEffect(
    () =>
      client.onKeyLink((key) => {
        setLink({ key, id: Date.now(), check: !hasKey.current });
        if (hasKey.current) go('key');
      }),
    [client, go],
  );

  // Клавиатура на ПК: Ctrl+1…4 — разделы, Ctrl+Shift+D — панель разработчика.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!e.ctrlKey || e.altKey || e.metaKey) return;
      if (e.shiftKey && e.code === 'KeyD') {
        e.preventDefault();
        openDev();
        return;
      }
      const tab = /^Digit[1-9]$/.test(e.code) ? tabsFor(layout.platform)[Number(e.code.slice(5)) - 1] : undefined;
      if (tab && !e.shiftKey && snap.key) {
        e.preventDefault();
        go(tab.screen);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [go, openDev, snap.key, layout.platform]);

  // Пришли на главную с экрана ключа или из раздела: нажатой кнопки больше нет, и фокус потерялся.
  // Ставим его на главную кнопку, чтобы Enter и читалка экрана продолжали с неё. При запуске — нет:
  // человек ещё ничего не нажимал, а задержанный Enter из меню «Пуск» нажал бы эту кнопку.
  const shown = snap.key ? router.screen : 'key';
  const lastShown = useRef(shown);
  const connectRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (lastShown.current === shown) return;
    lastShown.current = shown;
    const lost = !document.activeElement || document.activeElement === document.body;
    if (shown === 'home' && lost) connectRef.current?.focus({ preventScroll: true });
  }, [shown]);

  let content: ReactElement;
  if (!snap.key) {
    content = <KeyScreen key={link?.id ?? 0} replace={false} link={link} onLinkDone={clearLink} />;
  } else if (router.screen === 'key') {
    content = <KeyScreen key={link?.id ?? 0} replace link={link} onLinkDone={clearLink} />;
  } else if (router.screen === 'apps' && layout.platform === 'android') {
    content = <AppsScreen />;
  } else if (router.screen === 'killSwitch') {
    content = <KillSwitchScreen />;
  } else if (router.screen === 'about') {
    content = <AboutScreen />;
  } else {
    const screen =
      router.screen === 'servers' ? (
        <ServersScreen />
      ) : router.screen === 'apps' ? (
        <AppsScreen />
      ) : router.screen === 'settings' ? (
        <SettingsScreen onDevPanel={openDev} />
      ) : (
        <HomeScreen connectRef={connectRef} />
      );
    const updateDot = snap.update !== null;
    content =
      layout.kind === 'phone' ? (
        <PhoneShell updateDot={updateDot}>{screen}</PhoneShell>
      ) : (
        <DesktopShell updateDot={updateDot} onDevPanel={openDev}>
          {screen}
        </DesktopShell>
      );
  }

  return (
    <LayoutContext.Provider value={layout}>
      <RouterContext.Provider value={router}>
        {content}
        {devOpen && dev ? <DevPanel dev={dev} onClose={closeDev} /> : null}
      </RouterContext.Provider>
    </LayoutContext.Provider>
  );
}

function Localized({ dev }: { dev: MockControls | null }): ReactElement {
  const { settings } = useSnapshot();
  const locale = settings.language === 'system' ? detectLocale(navigator.languages) : settings.language;
  const i18n = useMemo(() => makeI18n(locale), [locale]);
  useApplyTheme(settings.theme);
  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);
  return (
    <I18nContext.Provider value={i18n}>
      <Screens dev={dev} />
    </I18nContext.Provider>
  );
}

export function App({ client, dev }: { client: VpnClient; dev: MockControls | null }): ReactElement {
  return (
    <VpnContext.Provider value={client}>
      <Localized dev={dev} />
    </VpnContext.Provider>
  );
}
