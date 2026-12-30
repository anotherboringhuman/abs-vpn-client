// Настоящий VpnClient в приложении. Ключ, подписка и список серверов идут из Rust
// (src-tauri/src/subscription.rs); сам ключ сюда не приходит — только маска.
// Подключение, выбранный сервер и настройки — тоже из Rust (src-tauri/src/vpn.rs).
// Туннель настоящий на Windows и Android. Подключение понарошку (исход — из панели разработчика)
// осталось только для платформ, где туннеля нет.
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { DROPS, FAKE_UPDATE, fakeInstall, type ConnectOutcome, type DevScenario, type MockControls, type RouteError, type RouteView } from './mock';
import type { AppUpdate, InstalledApp, KeyErrorCode, Latency, PickedApp, Settings, Snapshot, VpnClient } from './types';

/** Часть Snapshot, которую присылает Rust (`View` в subscription.rs). */
interface NativeView {
  key: Snapshot['key'];
  subscription: Snapshot['subscription'];
  list: Snapshot['list'];
}

/** Подключение, выбранный сервер и настройки (`View` в vpn.rs). */
interface VpnView {
  /** false — настоящего туннеля на этой платформе пока нет. */
  supported: boolean;
  connection: Snapshot['connection'];
  selectedId: string | null;
  settings: Settings;
  lockdown: boolean;
}

const SUBSCRIPTION_EVENT = 'abs://subscription';
const VPN_EVENT = 'abs://vpn';
const LATENCY_EVENT = 'abs://latency';
const LINK_EVENT = 'abs://key-link';
const UPDATE_EVENT = 'abs://update';
const STORE_SCENARIO = 'abs.dev.native';

const DEFAULT_SCENARIO: DevScenario = { hasKey: true, subscription: 'active', list: 'design', connect: 'ok', update: false };
const CONNECT_DELAY = 1600;
const ROUTE_ERRORS = new Set(['host', 'server', 'config', 'offline', 'failed']);

function load<T>(name: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(name);
    if (raw == null) return fallback;
    const value = JSON.parse(raw) as unknown;
    return typeof fallback === 'object' && fallback !== null ? { ...fallback, ...(value as object) } : (value as T);
  } catch {
    return fallback;
  }
}

function save(name: string, value: unknown) {
  try {
    localStorage.setItem(name, JSON.stringify(value));
  } catch {
    // Хранилище недоступно: значение живёт до перезапуска.
  }
}

export async function createNativeClient(): Promise<VpnClient & { dev: MockControls }> {
  const listeners = new Set<() => void>();
  const linkListeners = new Set<(key: string) => void>();
  let pendingLink: string | null = null;
  let scenario = load(STORE_SCENARIO, DEFAULT_SCENARIO);
  let connectTimer: ReturnType<typeof setTimeout> | null = null;

  const first = await invoke<NativeView>('subscription_state');
  const vpn = await invoke<VpnView>('vpn_state');
  /** Туннель настоящий: состояние подключения приходит из Rust. */
  const real = vpn.supported;

  let update = await invoke<AppUpdate | null>('update_state');

  let snap: Snapshot = {
    ...first,
    latency: await invoke<Record<string, Latency>>('latency_state'),
    selectedId: vpn.selectedId,
    connection: real ? vpn.connection : { state: 'off', since: null, error: null },
    update: scenario.update ? FAKE_UPDATE : update,
    settings: vpn.settings,
    lockdown: vpn.lockdown,
  };

  function set(patch: Partial<Snapshot>) {
    snap = { ...snap, ...patch };
    listeners.forEach((l) => {
      l();
    });
  }

  function applyView(view: NativeView) {
    set({ key: view.key, subscription: view.subscription, list: view.list });
    // Сервер мог пропасть из подписки: Rust вернёт «Лучшую локацию».
    void invoke<VpnView>('vpn_state').then(applyVpn);
    if (!view.key && !real) stop();
  }

  function applyVpn(view: VpnView) {
    set({ selectedId: view.selectedId, settings: view.settings, lockdown: view.lockdown, ...(real ? { connection: view.connection } : {}) });
  }

  function deliverLink(key: string) {
    if (linkListeners.size === 0) {
      pendingLink = key;
      return;
    }
    pendingLink = null;
    linkListeners.forEach((l) => {
      l(key);
    });
  }

  await listen<NativeView>(SUBSCRIPTION_EVENT, (e) => {
    applyView(e.payload);
  });
  await listen<VpnView>(VPN_EVENT, (e) => {
    applyVpn(e.payload);
  });
  await listen<Record<string, Latency>>(LATENCY_EVENT, (e) => {
    set({ latency: e.payload });
  });
  await listen<AppUpdate | null>(UPDATE_EVENT, (e) => {
    update = e.payload;
    if (!scenario.update) set({ update });
  });
  // Ответ мог прийти раньше, чем мы начали слушать.
  update = await invoke<AppUpdate | null>('update_state');
  if (!scenario.update) set({ update });
  await listen<string>(LINK_EVENT, (e) => {
    // Ссылку забрали по событию: Rust больше не держит её для запуска.
    void invoke('take_key_link');
    deliverLink(e.payload);
  });
  const launchLink = await invoke<string | null>('take_key_link');
  if (launchLink) pendingLink = launchLink;

  // ------------------------------------------------ подключение понарошку (платформы без туннеля)

  function setConnection(patch: Partial<Snapshot['connection']>) {
    set({ connection: { ...snap.connection, ...patch } });
  }

  function startConnect() {
    if (connectTimer) clearTimeout(connectTimer);
    if (!snap.list.best) return;
    const outcome: ConnectOutcome = scenario.connect;
    if (outcome === 'permission') {
      setConnection({ state: 'off', since: null, error: 'permission' });
      return;
    }
    setConnection({ state: 'connecting', since: null, error: null });
    connectTimer = setTimeout(() => {
      connectTimer = null;
      if (outcome === 'ok') setConnection({ state: 'on', since: snap.connection.since ?? Date.now(), error: null });
      else setConnection({ state: 'off', since: null, error: outcome });
    }, CONNECT_DELAY);
  }

  function stop() {
    if (connectTimer) clearTimeout(connectTimer);
    connectTimer = null;
    if (snap.connection.state !== 'off' || snap.connection.error) setConnection({ state: 'off', since: null, error: null });
  }

  const client: VpnClient & { dev: MockControls } = {
    getSnapshot: () => snap,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },

    async submitKey(key) {
      try {
        const error = await invoke<KeyErrorCode | null>('submit_key', { key });
        if (!error) applyView(await invoke<NativeView>('subscription_state'));
        return error;
      } catch {
        return 'unavailable';
      }
    },
    async copyKey() {
      try {
        return await invoke<boolean>('copy_key');
      } catch {
        return false;
      }
    },
    async copyReport() {
      try {
        return await invoke<boolean>('copy_report');
      } catch {
        return false;
      }
    },

    connect() {
      if (real) void invoke('vpn_connect');
      else startConnect();
    },
    disconnect() {
      if (real) void invoke('vpn_disconnect');
      else stop();
    },
    select(serverId) {
      if (serverId === snap.selectedId) return;
      // Сразу показываем выбор; Rust сохранит его и при включённом VPN переподключит.
      set({ selectedId: serverId });
      void invoke('vpn_select', { id: serverId });
      if (!real && snap.connection.state !== 'off') startConnect();
    },
    refresh() {
      if (!snap.key || snap.list.refreshing) return;
      void invoke('refresh_subscription');
    },
    checkLatency(visible, force) {
      void invoke('latency_check', { visible, force });
    },
    onKeyLink(listener) {
      linkListeners.add(listener);
      // Ссылка пришла до того, как экран подписался: отдаём её после монтирования.
      const timer = setTimeout(() => {
        if (pendingLink && linkListeners.has(listener)) deliverLink(pendingLink);
      }, 0);
      return () => {
        clearTimeout(timer);
        linkListeners.delete(listener);
      };
    },
    releaseBlock() {
      if (real) void invoke('vpn_release_block');
      else stop();
    },
    signIn() {
      if (real) void invoke('vpn_sign_in');
      else startConnect();
    },
    grantPermission() {
      if (real) {
        void invoke('vpn_grant');
        return;
      }
      scenario = { ...scenario, connect: scenario.connect === 'permission' ? 'ok' : scenario.connect };
      startConnect();
    },
    allowBackground() {
      if (real) void invoke('vpn_allow_background');
      else setConnection({ error: null });
    },

    addWidget: (kind) => invoke<boolean>('widget_add', { kind }).catch(() => false),

    installUpdate() {
      if (!scenario.update) {
        void invoke('update_install');
        return;
      }
      fakeInstall((fake) => {
        if (scenario.update) set({ update: fake });
      });
    },

    async installedApps() {
      try {
        return await invoke<InstalledApp[] | null>('apps_list');
      } catch {
        return null;
      }
    },
    async appIcons(ids) {
      try {
        return await invoke<Record<string, string>>('apps_icons', { ids });
      } catch {
        return {};
      }
    },
    async pickApp() {
      try {
        return await invoke<PickedApp>('apps_pick');
      } catch {
        return 'cancelled';
      }
    },
    siteDomain: (input) => invoke<string | null>('site_domain', { input }).catch(() => null),

    updateSettings(patch) {
      set({ settings: { ...snap.settings, ...patch } });
      void invoke('vpn_update_settings', { patch });
    },

    dev: {
      fakeData: false,
      getScenario: () => scenario,
      setScenario(patch) {
        scenario = { ...scenario, ...patch };
        save(STORE_SCENARIO, scenario);
        set({ update: scenario.update ? FAKE_UPDATE : update });
      },
      dropConnection(kind) {
        if (real || snap.connection.state === 'off') return;
        if (connectTimer) clearTimeout(connectTimer);
        connectTimer = null;
        setConnection(DROPS[kind]);
      },
      recheck() {
        void invoke('latency_check', { visible: [], force: true });
      },
      async route(host) {
        try {
          return await invoke<RouteView>('dev_route', { host, server: snap.selectedId });
        } catch (e) {
          return typeof e === 'string' && ROUTE_ERRORS.has(e) ? (e as RouteError) : 'failed';
        }
      },
    },
  };

  // С настоящим туннелем автоподключение делает Rust: он знает, не включён ли VPN уже.
  if (!real && snap.key && snap.settings.autoConnect) startConnect();
  return client;
}
