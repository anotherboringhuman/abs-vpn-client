// Корень интерфейса: язык, тема, вид (телефон или ПК), переходы, панель разработчика.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactElement } from 'react';
import { detectLocale, I18nContext, makeI18n } from './i18n';
import { detectPlatform, setSystemBars } from './platform';
import { AboutScreen } from './screens/AboutScreen';
import { AppearanceScreen } from './screens/AppearanceScreen';
import { AppsScreen } from './screens/AppsScreen';
import { HomeScreen } from './screens/HomeScreen';
import { KeyScreen, type KeyLink } from './screens/KeyScreen';
import { KillSwitchScreen } from './screens/KillSwitchScreen';
import { ServersScreen } from './screens/ServersScreen';
import { SettingsScreen } from './screens/SettingsScreen';
import { SitesScreen } from './screens/SitesScreen';
import { DevPanel } from './shell/DevPanel';
import { DesktopShell, PhoneShell, tabsFor } from './shell/Shell';
import { serversOnHome } from './state/appearance';
import { LayoutContext, useNarrow, useResolvedTheme, type Layout } from './state/hooks';
import { RouterContext, useHistoryRouter } from './state/router';
import { useClient, useSnapshot, VpnContext } from './vpn/context';
import type { MockControls } from './vpn/mock';
import type { Palette, Theme, VpnClient } from './vpn/types';

function useApplyTheme(theme: Theme, palette: Palette) {
  const resolved = useResolvedTheme(theme);
  // До первой отрисовки: иначе при запуске мелькнула бы чёрно-белая палитра.
  useLayoutEffect(() => {
    const root = document.documentElement;
    root.dataset.theme = resolved;
    root.dataset.palette = palette;
    root.style.colorScheme = resolved;
    setSystemBars(resolved === 'light');
  }, [resolved, palette]);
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
  const withList = serversOnHome(snap.settings, layout);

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

  // Клавиатура на ПК: Ctrl+1…5 — разделы по порядку, Ctrl+Shift+D — панель разработчика.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!e.ctrlKey || e.altKey || e.metaKey) return;
      if (e.shiftKey && e.code === 'KeyD') {
        e.preventDefault();
        openDev();
        return;
      }
      const tab = /^Digit[1-9]$/.test(e.code) ? tabsFor(layout.platform, withList)[Number(e.code.slice(5)) - 1] : undefined;
      if (tab && !e.shiftKey && snap.key) {
        e.preventDefault();
        go(tab.screen);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [go, openDev, snap.key, layout.platform, withList]);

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
  } else if (router.screen === 'sites' && layout.platform === 'android') {
    content = <SitesScreen />;
  } else if (router.screen === 'killSwitch') {
    content = <KillSwitchScreen />;
  } else if (router.screen === 'about') {
    content = <AboutScreen />;
  } else if (router.screen === 'appearance' && layout.kind === 'phone') {
    content = <AppearanceScreen />;
  } else {
    const screen =
      // На компьютере — внутри раздела: видно, как меняется меню слева.
      router.screen === 'appearance' ? (
        <AppearanceScreen />
      ) : router.screen === 'servers' && !withList ? (
        <ServersScreen />
      ) : router.screen === 'apps' ? (
        <AppsScreen />
      ) : router.screen === 'sites' ? (
        <SitesScreen />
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
  useApplyTheme(settings.theme, settings.palette);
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
