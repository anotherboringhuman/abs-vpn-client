// «Внешний вид»: тема и цвета, что стоит на главной, виджеты, порядок и состав списка серверов.
// Макета нет (просьба владельца от 30.12.2026): собрано из строк и переключателей настроек.
import { useEffect, useState, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { Segmented, Switch } from '../components/Controls';
import { ListGroup, SettingRow } from '../components/Lists';
import { PalettePicker } from '../components/PalettePicker';
import { useI18n } from '../i18n';
import { serversOnHome } from '../state/appearance';
import { useLayout, useResolvedTheme } from '../state/hooks';
import { useRouter } from '../state/router';
import { categories, LTE } from '../state/servers';
import { useClient, useSnapshot } from '../vpn/context';
import type { Theme, WidgetKind } from '../vpn/types';

export function AppearanceScreen(): ReactElement {
  const { settings, list } = useSnapshot();
  const client = useClient();
  const layout = useLayout();
  const { back } = useRouter();
  const { t, locale } = useI18n();
  const theme = useResolvedTheme(settings.theme);
  const withList = serversOnHome(settings, layout);
  const { hiddenServers } = settings;
  const [noWidgets, setNoWidgets] = useState(false);
  const addWidget = (kind: WidgetKind) => {
    void client.addWidget(kind).then((ok) => {
      setNoWidgets(!ok);
    });
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') back();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [back]);

  const themes: { value: Theme; label: string }[] = [
    { value: 'system', label: t('appearance.theme.system') },
    { value: 'light', label: t('appearance.theme.light') },
    { value: 'dark', label: t('appearance.theme.dark') },
  ];
  const show = (id: string, on: boolean) => {
    client.updateSettings({ hiddenServers: on ? hiddenServers.filter((h) => h !== id) : [...hiddenServers, id] });
  };
  const shown = categories(list, locale);

  const header = (
    <>
      <Button variant="ghost" size="sm" icon="chevron-left" className="key__back" onClick={back}>
        {t('key.back')}
      </Button>
      <h1 className="title-1">{t('appearance.title')}</h1>
    </>
  );
  const body = (
    <>
      <ListGroup title={t('appearance.theme.title')} bare>
        <Segmented label={t('appearance.theme.title')} options={themes} value={settings.theme} onChange={(v) => { client.updateSettings({ theme: v }); }} />
      </ListGroup>

      <ListGroup title={t('appearance.palette.title')} bare>
        <PalettePicker label={t('appearance.palette.title')} theme={theme} value={settings.palette} onChange={(v) => { client.updateSettings({ palette: v }); }} />
      </ListGroup>

      <ListGroup title={t('appearance.home.title')}>
        {layout.kind === 'desktop' ? (
          <SettingRow
            icon="globe"
            title={t('appearance.home.servers')}
            description={t('appearance.home.serversText')}
            control={<Switch label={t('appearance.home.servers')} checked={settings.serversOnHome} onChange={(v) => { client.updateSettings({ serversOnHome: v }); }} />}
          />
        ) : null}
        <SettingRow
          icon="refresh"
          title={t('appearance.home.refresh')}
          // Список серверов на главной приходит со своей кнопкой: вторая рядом ни к чему.
          description={t(withList ? 'appearance.home.refreshAlready' : 'appearance.home.refreshText')}
          control={<Switch label={t('appearance.home.refresh')} checked={withList || settings.refreshOnHome} disabled={withList} onChange={(v) => { client.updateSettings({ refreshOnHome: v }); }} />}
        />
      </ListGroup>

      {layout.platform === 'android' ? (
        <ListGroup title={t('appearance.widgets.title')} footer={<span role="status">{t(noWidgets ? 'appearance.widgets.manual' : 'appearance.widgets.hint')}</span>}>
          <SettingRow icon="shield" title={t('appearance.widgets.status')} description={t('appearance.widgets.statusText')} onClick={() => { addWidget('status'); }} />
          <SettingRow icon="power" title={t('appearance.widgets.button')} description={t('appearance.widgets.buttonText')} onClick={() => { addWidget('button'); }} />
        </ListGroup>
      ) : null}

      <ListGroup title={t('appearance.list.title')}>
        <SettingRow
          icon="sort"
          title={t('appearance.list.sort')}
          description={t('appearance.list.sortText')}
          control={<Switch label={t('appearance.list.sort')} checked={settings.sortByPing} onChange={(v) => { client.updateSettings({ sortByPing: v }); }} />}
        />
      </ListGroup>

      {shown.length ? (
        <ListGroup title={t('appearance.show.title')} footer={t('appearance.show.hint')}>
          {shown.map((c) => (
            <SettingRow
              key={c.id}
              title={c.title}
              description={c.id === LTE ? t('appearance.show.lte') : undefined}
              control={<Switch label={c.title} checked={!hiddenServers.includes(c.id)} onChange={(v) => { show(c.id, v); }} />}
            />
          ))}
        </ListGroup>
      ) : null}
    </>
  );

  if (layout.kind === 'desktop') {
    return (
      <div className="desk__column settings">
        <div className="servers__head">{header}</div>
        {body}
      </div>
    );
  }
  return (
    <div className="phone">
      <header className="phone__header apps__header">{header}</header>
      <main className="phone__scroll apps__scroll settings">{body}</main>
    </div>
  );
}
