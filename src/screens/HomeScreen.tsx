// Главная: статус, кнопка, ошибка (один Notice), сервер, подписка.
// design/static/phone-home.html и desktop-home.html; ошибки — docs/product.md, «Тексты состояний».
import type { ReactElement, Ref } from 'react';
import { Button } from '../components/Button';
import { ConnectButton, ConnectionStatus } from '../components/Connection';
import { Notice } from '../components/Controls';
import { Icon } from '../components/Icon';
import { ListGroup } from '../components/Lists';
import { Brand } from '../components/Logo';
import { RefreshButton } from '../components/RefreshButton';
import { ServerLink } from '../components/ServerRow';
import { config } from '../config';
import { cx } from '../components/cx';
import { useI18n, type MessageKey } from '../i18n';
import { openUrl } from '../platform';
import { serversOnHome } from '../state/appearance';
import { chosen, pastVpn, splitText } from '../state/choice';
import { daysLeft, formatAgo, formatDate, formatTimer } from '../state/format';
import { selectedServer, useLayout, useNow, useServerView } from '../state/hooks';
import { useRouter } from '../state/router';
import { isShown } from '../state/servers';
import { useClient, useSnapshot } from '../vpn/context';
import type { Snapshot, VpnErrorCode } from '../vpn/types';
import { HomeServers } from './ServersScreen';

/**
 * Ошибка на главной: сначала ошибка подключения, потом лимит устройств или трафика, потом закончившаяся
 * подписка. Просьба про батарею — не ошибка, а совет: она уступает место всему остальному.
 */
function homeError(snap: Snapshot, now: number): VpnErrorCode | null {
  const error = snap.connection.error;
  if (error && error !== 'battery') return error;
  if (snap.subscription?.limit) return snap.subscription.limit;
  const expires = snap.subscription?.expiresAt;
  if (expires != null && expires <= now) return 'expired';
  return error;
}

/** Интернет закрыт, VPN выключен. Что делать, зависит от того, почему он не включился. */
function blockedText(reason: VpnErrorCode | null | undefined): MessageKey {
  if (reason === 'serverDown') return 'home.error.blocked.textOff';
  if (reason === 'otherVpn') return 'home.error.blocked.textOtherVpn';
  if (reason === 'offline') return 'home.error.blocked.textOffline';
  if (reason === 'service') return 'home.error.blocked.textService';
  return 'home.error.blocked.textIdle';
}

// «Подписка закончилась» без кнопки: «Продлить» стоит в строке подписки чуть ниже.
function ErrorNotice({ code, snap }: { code: VpnErrorCode; snap: Snapshot }): ReactElement {
  const { t, locale } = useI18n();
  const client = useClient();
  const { go } = useRouter();
  const layout = useLayout();
  const refill = snap.subscription?.trafficRefillAt;
  const android = layout.platform === 'android';
  const connecting = snap.connection.state === 'connecting';
  // VPN не отвечает, но приложения, которые идут мимо него, работают: закрыт не весь интернет.
  const partly = code === 'blocked' && connecting && pastVpn(snap.connection.apps);
  // На телефоне те же беды чинятся в других местах, а при подключении приложение ждёт сеть само:
  // там свои тексты.
  const text =
    (code === 'service' || code === 'portal' || code === 'blocked' || code === 'otherVpn') && android
      ? t(`home.error.${code}.textAndroid`)
      : (code === 'offline' || code === 'serverDown') && connecting
        ? t(`home.error.${code}.textWaiting`)
        : code === 'traffic' && !refill
          ? t('home.error.traffic.textNoDate')
          : partly
            ? t('home.error.blocked.textApps')
            : code === 'blocked' && !connecting
              ? t(blockedText(snap.connection.reason))
              : t(`home.error.${code}.text`, { date: refill ? formatDate(refill, locale, false) : '' });
  const action =
    code === 'portal' ? (
      <Button variant="secondary" size="sm" onClick={() => { client.signIn(); }}>
        {t('home.action.signIn')}
      </Button>
    ) : code === 'serverDown' && !serversOnHome(snap.settings, layout) ? (
      <Button variant="secondary" size="sm" onClick={() => { go('servers'); }}>
        {t('home.action.servers')}
      </Button>
    ) : code === 'traffic' ? (
      <Button variant="secondary" size="sm" onClick={() => void openUrl(config.links.getKey)}>
        {t('home.action.renew')}
      </Button>
    ) : code === 'permission' ? (
      <Button variant="secondary" size="sm" onClick={() => { client.grantPermission(); }}>
        {t('home.action.allow')}
      </Button>
    ) : code === 'battery' ? (
      <Button variant="secondary" size="sm" onClick={() => { client.allowBackground(); }}>
        {t('home.action.allow')}
      </Button>
    ) : code === 'blocked' ? (
      <Button variant="secondary" size="sm" onClick={() => { client.releaseBlock(); }}>
        {t(android ? 'home.action.settings' : 'home.action.unblock')}
      </Button>
    ) : null;
  return (
    <Notice tone="danger" title={t(partly ? 'home.error.blocked.titleApps' : `home.error.${code}.title`)} action={action}>
      {text}
    </Notice>
  );
}

function SubscriptionRow({ snap, now, refresh }: { snap: Snapshot; now: number; refresh: boolean }): ReactElement | null {
  const i18n = useI18n();
  const { t, tp, locale } = i18n;
  const sub = snap.subscription;
  if (!sub) return null;
  const renew = (
    <Button variant="secondary" size="sm" onClick={() => void openUrl(config.links.getKey)}>
      {t('home.subscription.renew')}
    </Button>
  );
  let title: string;
  let note: string | null = null;
  let showRenew = false;
  if (sub.expiresAt == null) {
    title = t('home.subscription.unlimited');
  } else if (sub.expiresAt <= now) {
    title = t('home.subscription.expired', { date: formatDate(sub.expiresAt, locale, false) });
    showRenew = true;
  } else {
    const days = daysLeft(sub.expiresAt, now);
    title = t('home.subscription.activeUntil', { date: formatDate(sub.expiresAt, locale) });
    note = tp('home.subscription.daysLeft', days);
    showRenew = days <= 3;
  }
  return (
    <ListGroup title={t('home.subscription.title')} bare className="home__group">
      <div className={cx('abs-row', 'subrow', showRenew && 'has-action', refresh && 'has-refresh')}>
        <span className="subrow__icon">
          <Icon name="calendar" size={22} />
        </span>
        <span className="subrow__text">
          <span className="headline abs-row__title">{title}</span>
          {note ? (
            <span className="caption abs-row__sub">{note}</span>
          ) : null}
          {refresh ? <span className="caption abs-row__sub">{t('home.subscription.updated', { ago: formatAgo(sub.updatedAt, now, i18n) })}</span> : null}
        </span>
        {refresh ? <RefreshButton /> : null}
        {showRenew ? renew : null}
      </div>
    </ListGroup>
  );
}

export function HomeScreen({ connectRef }: { connectRef: Ref<HTMLButtonElement> }): ReactElement {
  const snap = useSnapshot();
  const client = useClient();
  const layout = useLayout();
  const { go } = useRouter();
  const i18n = useI18n();
  const { t } = i18n;
  const view = useServerView();
  const { state, since, apps, sites } = snap.connection;
  const now = useNow(1000);

  const selected = selectedServer(snap);
  const serverView = selected ? view(selected.server, snap.latency[selected.server.id], selected.best, false) : null;
  const error = homeError(snap, now);
  const { settings } = snap;
  const withList = serversOnHome(settings, layout);
  // Рядом со списком строка «Сервер» повторяла бы его. Нужна, только если выбранный в нём скрыт.
  const showSelected = !withList || !isShown(snap.list, settings.hiddenServers, settings.sortByPing, selected?.best ? null : (selected?.server.id ?? null));

  const notes = [apps?.count ? splitText('apps', apps, i18n) : '', sites?.count ? splitText('sites', sites, i18n) : ''].filter(Boolean);
  const expected = chosen(settings.apps).length + chosen(settings.sites).length > 0;
  const status = (
    <ConnectionStatus
      state={state}
      {...(state === 'on' && since != null ? { time: formatTimer(now - since) } : {})}
      // «Подключено» — не про все приложения и сайты. Сколько их, говорит сам VPN, а не настройки.
      {...(state === 'on' && notes.length ? { note: notes.join(' · ') } : expected ? { note: null } : {})}
    />
  );
  const button = <ConnectButton ref={connectRef} state={state} onClick={() => {
        if (state === 'off') client.connect();
        else client.disconnect();
      }} />;
  const groups = (
    <>
      {error ? <ErrorNotice code={error} snap={snap} /> : null}
      {serverView && showSelected ? (
        <ListGroup title={t('home.server.title')} bare className="home__group">
          <ServerLink view={serverView} {...(withList ? {} : { onClick: () => { go('servers'); } })} />
        </ListGroup>
      ) : null}
      <SubscriptionRow snap={snap} now={now} refresh={settings.refreshOnHome && !withList} />
    </>
  );

  if (layout.kind === 'desktop') {
    const home = (
      <div className="desk__home">
        <div className="desk__home-column">
          {status}
          {button}
          <div className="desk__home-bottom">{groups}</div>
        </div>
      </div>
    );
    if (!withList) return home;
    return (
      <div className="desk__split">
        {home}
        <HomeServers />
      </div>
    );
  }
  return (
    <>
      <header className="phone__header phone__header--home">
        <Brand />
      </header>
      <main className="home__scroll">
        <div className="home__center">
          {status}
          {button}
        </div>
        <div className="home__bottom">{groups}</div>
      </main>
    </>
  );
}
