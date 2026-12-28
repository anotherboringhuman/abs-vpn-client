// Оболочки экранов: телефон — вкладки снизу; ПК — меню слева 220px, «Поддержка» и версия внизу.
import type { ReactElement, ReactNode } from 'react';
import { Icon, type IconName } from '../components/Icon';
import { Brand } from '../components/Logo';
import { config } from '../config';
import { useI18n } from '../i18n';
import { openUrl } from '../platform';
import type { Platform } from '../platform';
import { useLayout } from '../state/hooks';
import { useRouter, type Screen } from '../state/router';
import { VersionText } from '../screens/SettingsScreen';

interface Tab {
  screen: Screen;
  icon: IconName;
  label: 'nav.home' | 'nav.servers' | 'nav.apps' | 'nav.settings';
}

const ALL_TABS: readonly Tab[] = [
  { screen: 'home', icon: 'shield', label: 'nav.home' },
  { screen: 'servers', icon: 'globe', label: 'nav.servers' },
  { screen: 'apps', icon: 'apps', label: 'nav.apps' },
  { screen: 'settings', icon: 'settings', label: 'nav.settings' },
];

/** Разделы по порядку. На Android «Приложения» — строка в настройках. */
export function tabsFor(platform: Platform): readonly Tab[] {
  return platform === 'android' ? ALL_TABS.filter((tab) => tab.screen !== 'apps') : ALL_TABS;
}

function TabIcon({ icon, size, dot }: { icon: IconName; size: number; dot: boolean }): ReactElement {
  return (
    <span className="tab__icon">
      <Icon name={icon} size={size} />
      {dot ? <span className="dot" /> : null}
    </span>
  );
}

export function PhoneShell({ children, updateDot }: { children: ReactNode; updateDot: boolean }): ReactElement {
  const { screen, go } = useRouter();
  const { t } = useI18n();
  const tabs = tabsFor(useLayout().platform);
  return (
    <div className="phone">
      {children}
      <nav className="tabbar" aria-label={t('nav.label')}>
        {tabs.map((tab) => {
          const on = tab.screen === screen;
          const dot = updateDot && tab.screen === 'settings';
          return (
            <button key={tab.screen} type="button" className={on ? 'tab is-on' : 'tab'} aria-current={on ? 'page' : undefined} onClick={() => { go(tab.screen); }}>
              <TabIcon icon={tab.icon} size={24} dot={dot} />
              <span className="caption tab__label">
                {t(tab.label)}
                {dot ? <span className="sr-only">, {t('nav.updateDot')}</span> : null}
              </span>
            </button>
          );
        })}
      </nav>
    </div>
  );
}

export function DesktopShell({ children, updateDot, onDevPanel }: { children: ReactNode; updateDot: boolean; onDevPanel: () => void }): ReactElement {
  const { screen, go } = useRouter();
  const { t } = useI18n();
  const tabs = tabsFor(useLayout().platform);
  return (
    <div className="desk">
      <aside className="desk__aside">
        <Brand />
        <nav className="desk__nav" aria-label={t('nav.label')}>
          {tabs.map((tab, i) => {
            const on = tab.screen === screen;
            const dot = updateDot && tab.screen === 'settings';
            return (
              <button
                key={tab.screen}
                type="button"
                className={on ? 'nav is-on body-strong' : 'nav body-strong'}
                aria-current={on ? 'page' : undefined}
                aria-keyshortcuts={`Control+${i + 1}`}
                onClick={() => { go(tab.screen); }}
              >
                <span className="nav__icon">
                  <Icon name={tab.icon} size={20} />
                  {dot ? <span className="dot" /> : null}
                </span>
                {t(tab.label)}
                {dot ? <span className="sr-only">, {t('nav.updateDot')}</span> : null}
              </button>
            );
          })}
        </nav>
        <div className="desk__foot">
          <a
            className="caption link"
            href={config.links.support}
            onClick={(e) => {
              e.preventDefault();
              void openUrl(config.links.support);
            }}
          >
            {t('settings.app.support')}
          </a>
          <VersionText onSecretTap={onDevPanel} withCore={false} />
        </div>
      </aside>
      {/* Свой блок у каждого раздела: новый открывается сверху, а не там, где прокрутили прежний. */}
      <main key={screen} className="desk__main">
        {children}
      </main>
    </div>
  );
}
