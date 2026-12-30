// Оболочки экранов: телефон — вкладки снизу; ПК — меню слева 220px, «Поддержка» и версия внизу.
// Серверы на главной — меню из одних значков.
import type { MouseEvent, ReactElement, ReactNode } from 'react';
import { cx } from '../components/cx';
import { Icon, type IconName } from '../components/Icon';
import { Brand } from '../components/Logo';
import { Tip } from '../components/Tip';
import { config } from '../config';
import { useI18n } from '../i18n';
import { openUrl } from '../platform';
import type { Platform } from '../platform';
import { serversOnHome } from '../state/appearance';
import { useLayout } from '../state/hooks';
import { useRouter, type Screen } from '../state/router';
import { VersionText } from '../screens/SettingsScreen';
import { useSnapshot } from '../vpn/context';

interface Tab {
  screen: Screen;
  icon: IconName;
  label: 'nav.home' | 'nav.servers' | 'nav.apps' | 'nav.sites' | 'nav.settings';
}

const ALL_TABS: readonly Tab[] = [
  { screen: 'home', icon: 'shield', label: 'nav.home' },
  { screen: 'servers', icon: 'globe', label: 'nav.servers' },
  { screen: 'apps', icon: 'apps', label: 'nav.apps' },
  { screen: 'sites', icon: 'sites', label: 'nav.sites' },
  { screen: 'settings', icon: 'settings', label: 'nav.settings' },
];

/** Разделы по порядку. На Android «Приложения» и «Сайты» — строки в настройках. Серверы на главной — вкладка не нужна. */
export function tabsFor(platform: Platform, serversOnHome = false): readonly Tab[] {
  const hidden = [...(platform === 'android' ? ['apps', 'sites'] : []), ...(serversOnHome ? ['servers'] : [])];
  return ALL_TABS.filter((tab) => !hidden.includes(tab.screen));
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
  const layout = useLayout();
  // Список серверов занимает место на главной: от меню остаются значки, названия — в подсказках.
  const compact = serversOnHome(useSnapshot().settings, layout);
  const tabs = tabsFor(layout.platform, compact);
  // «Внешний вид» открывается внутри настроек, а серверы переехали на главную.
  const section = screen === 'appearance' ? 'settings' : compact && screen === 'servers' ? 'home' : screen;
  const support = {
    href: config.links.support,
    onClick: (e: MouseEvent) => {
      e.preventDefault();
      void openUrl(config.links.support);
    },
  };
  return (
    <div className="desk">
      <aside className={compact ? 'desk__aside is-compact' : 'desk__aside'}>
        <Brand compact={compact} />
        <nav className="desk__nav" aria-label={t('nav.label')}>
          {tabs.map((tab, i) => {
            const on = tab.screen === section;
            const dot = updateDot && tab.screen === 'settings';
            const label = t(tab.label);
            return (
              <button
                key={tab.screen}
                type="button"
                className={cx('nav', 'body-strong', on && 'is-on', compact && 'has-tip')}
                aria-label={compact ? [label, dot ? t('nav.updateDot') : null].filter(Boolean).join(', ') : undefined}
                aria-current={on ? 'page' : undefined}
                aria-keyshortcuts={`Control+${i + 1}`}
                onClick={() => { go(tab.screen); }}
              >
                <span className="nav__icon">
                  <Icon name={tab.icon} size={20} />
                  {dot ? <span className="dot" /> : null}
                </span>
                {compact ? (
                  <Tip text={label} />
                ) : (
                  <>
                    {label}
                    {dot ? <span className="sr-only">, {t('nav.updateDot')}</span> : null}
                  </>
                )}
              </button>
            );
          })}
        </nav>
        {compact ? (
          <a className="nav has-tip desk__support" aria-label={t('settings.app.support')} {...support}>
            <span className="nav__icon">
              <Icon name="message" size={20} />
            </span>
            <Tip text={t('settings.app.support')} />
          </a>
        ) : (
          <div className="desk__foot">
            <a className="caption link" {...support}>
              {t('settings.app.support')}
            </a>
            <VersionText onSecretTap={onDevPanel} withCore={false} />
          </div>
        )}
      </aside>
      {/* Свой блок у каждого раздела: новый открывается сверху, а не там, где прокрутили прежний. */}
      <main key={screen} className="desk__main">
        {children}
      </main>
    </div>
  );
}
