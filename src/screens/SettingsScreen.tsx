// Настройки: design/static/phone-settings.html и desktop-settings.html, плюс то, чего в макете нет
//: новая версия, Kill Switch на Android, язык, группа «Приложение», версия.
import { useEffect, useRef, useState, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { Notice, Segmented, Switch } from '../components/Controls';
import { ListGroup, SettingRow } from '../components/Lists';
import { config } from '../config';
import { useI18n } from '../i18n';
import { openUrl } from '../platform';
import { pastVpn, splitOf, splitText } from '../state/choice';
import { formatAgo } from '../state/format';
import { useLayout, useNow } from '../state/hooks';
import { useRouter } from '../state/router';
import { useClient, useSnapshot } from '../vpn/context';
import type { AppUpdate, LanguageSetting } from '../vpn/types';

export function VersionText({ onSecretTap, withCore }: { onSecretTap: () => void; withCore: boolean }): ReactElement {
  const { t } = useI18n();
  const text = [t('app.version', { version: __APP_VERSION__ }), withCore ? t('app.core', { version: __CORE_VERSION__ }) : null]
    .filter(Boolean)
    .join(' · ');
  // Семь нажатий подряд (между нажатиями меньше 1,5 с) открывают панель разработчика
  // в тестовых сборках.
  const taps = useRef<number[]>([]);
  return (
    <button
      type="button"
      tabIndex={-1}
      className="caption version"
      onClick={(e) => {
        if (!__TEST_BUILD__) return;
        const last = taps.current[taps.current.length - 1];
        taps.current = last !== undefined && e.timeStamp - last < 1500 ? [...taps.current, e.timeStamp] : [e.timeStamp];
        if (taps.current.length >= 7) {
          taps.current = [];
          onSecretTap();
        }
      }}
    >
      {text}
    </button>
  );
}

/** Одна плашка на всё обновление: предложение, загрузка, отказ в разрешении, ошибка. */
function UpdateNotice({ update, killSwitch }: { update: AppUpdate; killSwitch: boolean }): ReactElement {
  const { t } = useI18n();
  const client = useClient();
  const android = useLayout().platform === 'android';
  const { phase } = update;
  const busy = phase === 'downloading' || phase === 'installing';
  const text =
    phase === 'available' ? t(android ? 'settings.update.textAndroid' : killSwitch ? 'settings.update.textKillSwitch' : 'settings.update.text') : t(`settings.update.${phase}`, { percent: update.percent });
  return (
    <Notice
      title={t('settings.update.title', { version: update.version })}
      action={
        <>
          <Button variant="secondary" size="sm" loading={busy} onClick={() => { client.installUpdate(); }}>
            {t('settings.update.action')}
          </Button>
          {phase === 'failed' ? (
            <Button variant="ghost" size="sm" onClick={() => void openUrl(config.links.site)}>
              {t('settings.update.site')}
            </Button>
          ) : null}
        </>
      }
    >
      {text}
    </Notice>
  );
}

export function SettingsScreen({ onDevPanel }: { onDevPanel: () => void }): ReactElement {
  const snap = useSnapshot();
  const client = useClient();
  const layout = useLayout();
  const { go } = useRouter();
  const i18n = useI18n();
  const { t } = i18n;
  const now = useNow(30_000);
  const [copied, setCopied] = useState(false);
  const [report, setReport] = useState<'text' | 'copied' | 'failed'>('text');
  const { settings, connection } = snap;
  // Включённый VPN сам говорит, что у него стоит: выбор мог ещё не подействовать.
  const split = (what: 'apps' | 'sites') => {
    const choice = settings[what];
    return connection[what] ?? splitOf(choice, connection.state === 'on' ? [] : undefined);
  };
  const apps = split('apps');
  const phone = layout.kind === 'phone';
  const android = layout.platform === 'android';

  useEffect(() => {
    if (!copied) return;
    const id = setTimeout(() => {
      setCopied(false);
    }, 2000);
    return () => {
      clearTimeout(id);
    };
  }, [copied]);

  useEffect(() => {
    if (report === 'text') return;
    const id = setTimeout(() => {
      setReport('text');
    }, 6000);
    return () => {
      clearTimeout(id);
    };
  }, [report]);

  const copyReport = async () => {
    setReport((await client.copyReport()) ? 'copied' : 'failed');
  };

  const copy = async () => {
    if (await client.copyKey()) setCopied(true);
  };

  const languages: { value: LanguageSetting; label: string }[] = [
    { value: 'system', label: t('settings.language.system') },
    { value: 'ru', label: t('settings.language.ru') },
    { value: 'en', label: t('settings.language.en') },
  ];

  const content = (
    <>
      {snap.update ? (
        <UpdateNotice update={snap.update} killSwitch={settings.killSwitch} />
      ) : null}

      <ListGroup title={t('settings.connection')}>
        {android ? null : (
          <SettingRow
            icon="power"
            title={t('settings.startup.title')}
            description={t('settings.startup.text')}
            control={
              <Switch label={t('settings.startup.title')} checked={settings.launchAtStartup} onChange={(v) => { client.updateSettings({ launchAtStartup: v }); }} />
            }
          />
        )}
        <SettingRow
          icon="bolt"
          title={t('settings.autoConnect.title')}
          description={t('settings.autoConnect.text')}
          control={<Switch label={t('settings.autoConnect.title')} checked={settings.autoConnect} onChange={(v) => { client.updateSettings({ autoConnect: v }); }} />}
        />
        <SettingRow
          icon="apps"
          title={t('apps.title')}
          description={splitText('apps', apps, i18n)}
          onClick={() => {
            go('apps');
          }}
        />
        <SettingRow
          icon="sites"
          title={t('sites.title')}
          description={splitText('sites', split('sites'), i18n)}
          onClick={() => {
            go('sites');
          }}
        />
        {android ? (
          <SettingRow
            icon="lock"
            title={t('settings.killSwitch.title')}
            description={t('settings.killSwitch.android')}
            onClick={() => {
              go('killSwitch');
            }}
          />
        ) : (
          <SettingRow
            icon="lock"
            title={t('settings.killSwitch.title')}
            description={t(pastVpn(apps) ? 'settings.killSwitch.textApps' : 'settings.killSwitch.text')}
            control={<Switch label={t('settings.killSwitch.title')} checked={settings.killSwitch} onChange={(v) => { client.updateSettings({ killSwitch: v }); }} />}
          />
        )}
      </ListGroup>

      <ListGroup title={t('settings.look')}>
        <SettingRow icon="drop" title={t('appearance.title')} description={t(layout.platform === 'android' ? 'appearance.aboutPhone' : 'appearance.about')} onClick={() => { go('appearance'); }} />
      </ListGroup>

      <ListGroup title={t('settings.language.title')} bare>
        <Segmented label={t('settings.language.title')} options={languages} value={settings.language} onChange={(v) => { client.updateSettings({ language: v }); }} />
      </ListGroup>

      <ListGroup title={t('settings.key.title')}>
        {snap.key ? (
          <SettingRow
            icon="shield-check"
            title={t('settings.key.active')}
            description={snap.key.masked}
            monoDescription
            control={
              phone ? (
                <Button variant="ghost" size="sm" icon={copied ? 'check' : 'copy'} aria-label={copied ? t('settings.key.copied') : t('settings.key.copyAria')} onClick={() => void copy()} />
              ) : (
                <Button variant="ghost" size="sm" icon={copied ? 'check' : 'copy'} onClick={() => void copy()}>
                  {copied ? t('settings.key.copied') : t('settings.key.copy')}
                </Button>
              )
            }
          />
        ) : null}
        <SettingRow
          icon="refresh"
          title={t('settings.key.subscription')}
          description={snap.subscription ? t('servers.updated', { ago: formatAgo(snap.subscription.updatedAt, now, i18n) }) : undefined}
          control={
            <Button variant="secondary" size="sm" loading={snap.list.refreshing} onClick={() => { client.refresh(); }}>
              {t('settings.key.refresh')}
            </Button>
          }
        />
        <SettingRow icon="user" title={t('settings.key.replace')} onClick={() => { go('key'); }} />
      </ListGroup>

      <ListGroup title={t('settings.app.title')}>
        {phone ? <SettingRow icon="message" title={t('settings.app.support')} external onClick={() => void openUrl(config.links.support)} /> : null}
        <SettingRow
          icon="info"
          title={t('settings.app.report.title')}
          description={<span role="status">{t(`settings.app.report.${report}`)}</span>}
          control={
            phone ? (
              <Button variant="ghost" size="sm" icon={report === 'copied' ? 'check' : 'copy'} aria-label={t('settings.app.report.copyAria')} onClick={() => void copyReport()} />
            ) : (
              <Button variant="ghost" size="sm" icon={report === 'copied' ? 'check' : 'copy'} aria-label={t('settings.app.report.copyAria')} onClick={() => void copyReport()}>
                {t('settings.app.report.copy')}
              </Button>
            )
          }
        />
        <SettingRow icon="shield" title={t('settings.app.privacy')} external onClick={() => void openUrl(config.links.privacy)} />
        <SettingRow icon="document" title={t('settings.app.offer')} external onClick={() => void openUrl(config.links.offer)} />
        <SettingRow icon="star" title={t('settings.app.about')} onClick={() => { go('about'); }} />
      </ListGroup>

      <p className="settings__version">
        <VersionText onSecretTap={onDevPanel} withCore />
      </p>
    </>
  );

  if (!phone) {
    return (
      <div className="desk__column settings">
        <h1 className="title-1">{t('settings.title')}</h1>
        {content}
      </div>
    );
  }
  return (
    <>
      <header className="phone__header">
        <h1 className="title-1">{t('settings.title')}</h1>
      </header>
      <main className="phone__scroll settings">{content}</main>
    </>
  );
}
