// Заглушка VpnClient для этапа 2: ненастоящие данные, подключение с задержкой, ошибки по выбору
// в панели разработчика. Ключ хранится только в памяти и никуда не уходит.
import { config } from '../config';
import { detectPlatform } from '../platform';
import { chosen, NO_CHOICE, splitOf } from '../state/choice';
import { MOCK_ADDED, MOCK_APPS, MOCK_PC_APPS, mockList, type ListPreset, type MockPing } from './mock-data';
import type { AppUpdate, Choice, KeyErrorCode, Latency, Settings, Snapshot, Subscription, VpnClient, VpnErrorCode } from './types';

const DAY = 24 * 60 * 60 * 1000;

export type SubscriptionPreset = 'active' | 'soon' | 'expired' | 'unlimited';
export type ConnectOutcome = 'ok' | Exclude<VpnErrorCode, 'blocked' | 'portal'>;

/** Что случилось с включённым VPN: такие состояния приходят от службы. */
export type Drop = 'blocked' | 'offline' | 'server' | 'portal' | 'dead';
export const DROPS: Record<Drop, Partial<Snapshot['connection']>> = {
  blocked: { state: 'connecting', error: 'blocked' },
  offline: { state: 'connecting', error: 'offline' },
  server: { state: 'connecting', error: 'serverDown' },
  portal: { state: 'connecting', error: 'portal' },
  dead: { state: 'off', since: null, error: 'blocked', reason: 'serverDown' },
};

export interface DevScenario {
  hasKey: boolean;
  subscription: SubscriptionPreset;
  list: ListPreset;
  /** Чем закончится следующее подключение. */
  connect: ConnectOutcome;
  update: boolean;
}

export type RouteExit = 'direct' | 'vpn' | 'block' | 'dns' | 'unknown';

/** Ответ ядра (`Hit` в crates/abs-core/src/route.rs). */
export interface RouteHit {
  kind: 'site' | 'quic' | 'torrent';
  exit: RouteExit;
  /** Метка выхода или балансера из JSON владельца. */
  tag: string;
  /** Номер правила в JSON владельца, с единицы; null — ни одно не подошло. */
  rule: number | null;
  text: string | null;
}

/** `RouteView` в src-tauri/src/route.rs. */
export interface RouteView {
  host: string;
  no_address: boolean;
  hits: RouteHit[];
}

export type RouteError = 'host' | 'server' | 'config' | 'offline' | 'failed';

export interface MockControls {
  /** true — заглушка: ключ, подписка и список ненастоящие и переключаются в панели. */
  readonly fakeData: boolean;
  getScenario(): DevScenario;
  setScenario(patch: Partial<DevScenario>): void;
  /** VPN был включён и оборвался. */
  dropConnection(kind: Drop): void;
  /** Заново проверить задержку серверов. */
  recheck(): void;
  /** Куда пойдёт сайт в выбранной локации по правилам из подписки. */
  route(host: string): Promise<RouteView | RouteError>;
}

/** Ненастоящая новая версия из панели разработчика: «скачивается» и просит нажать ещё раз. */
export const FAKE_UPDATE: AppUpdate = { version: '9.9.9', phase: 'available', percent: 0 };

export function fakeInstall(set: (update: AppUpdate) => void): void {
  let percent = 0;
  const step = () => {
    set({ ...FAKE_UPDATE, phase: 'downloading', percent });
    percent += 10;
    if (percent <= 100) setTimeout(step, 250);
    else set({ ...FAKE_UPDATE, phase: 'failed' });
  };
  step();
}

const DEFAULT_SCENARIO: DevScenario = { hasKey: true, subscription: 'active', list: 'design', connect: 'ok', update: false };
const DEFAULT_SETTINGS: Settings = {
  autoConnect: false,
  killSwitch: false,
  launchAtStartup: true,
  theme: 'system',
  palette: 'classic',
  refreshOnHome: false,
  serversOnHome: false,
  sortByPing: false,
  hiddenServers: [],
  language: 'system',
  apps: NO_CHOICE,
  sites: NO_CHOICE,
};
/** Ненастоящий ключ для показа в настройках, как в макете. */
const DEMO_KEY = `https://${config.subscriptionHosts[0] ?? 'example.com'}/7Kp2xQ9mLr4Wd1Ze8a8f3`;

const STORE_SETTINGS = 'abs.settings';
const STORE_SCENARIO = 'abs.dev.scenario';

function load<T extends object>(name: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(name);
    return raw ? { ...fallback, ...(JSON.parse(raw) as Partial<T>) } : fallback;
  } catch {
    return fallback;
  }
}

function save(name: string, value: unknown) {
  try {
    localStorage.setItem(name, JSON.stringify(value));
  } catch {
    // Хранилище недоступно: настройки живут до перезапуска.
  }
}

/** `https://page2.…/7Kp2••••a8f3`: видно, какой ключ, но не сам ключ. */
export function maskKey(key: string): string {
  try {
    const url = new URL(key);
    const token = url.pathname.split('/').filter(Boolean).pop() ?? '';
    const head = url.hostname.split('.')[0] ?? '';
    return token.length > 8 ? `https://${head}.…/${token.slice(0, 4)}••••${token.slice(-4)}` : `https://${head}.…`;
  } catch {
    return '••••';
  }
}

/** Проверка ключа заглушкой: домен из config, «404» в ссылке — ключ не найден и т. п. */
export function mockCheckKey(input: string): KeyErrorCode | null {
  let url: URL;
  try {
    url = new URL(input.trim());
  } catch {
    return 'invalid';
  }
  if (url.protocol !== 'https:' || !config.subscriptionHosts.includes(url.hostname)) return 'invalid';
  if (url.pathname.length < 2) return 'invalid';
  if (url.pathname.includes('404')) return 'notFound';
  if (url.pathname.includes('offline')) return 'offline';
  if (url.pathname.includes('devices')) return 'devices';
  if (url.pathname.includes('unavailable')) return 'unavailable';
  return null;
}

/** Упрощённый `domain_of` из crates/abs-core/src/sites.rs. */
export function mockSiteDomain(input: string): string | null {
  const host = input.trim().replace(/^[a-z]+:\/\//i, '').split(/[/?#:]/)[0] ?? '';
  try {
    const domain = new URL(`https://${host}`).hostname.replace(/^www\.(?=.*\.)/, '');
    return /^[^.].*\.(?=.*[a-z])[a-z0-9-]+$/.test(domain) ? domain : null;
  } catch {
    return null;
  }
}

function subscriptionFor(preset: SubscriptionPreset, now: number): Subscription {
  const expiresAt = {
    active: now + 30 * DAY - 60_000,
    soon: now + 3 * DAY - 60_000,
    expired: now - 5 * DAY,
    unlimited: null,
  }[preset];
  return { expiresAt, updatedAt: now - 12 * 60_000, trafficRefillAt: now + 9 * DAY, limit: null };
}

export function createMockClient(options: { connectDelay?: number; now?: () => number } = {}): VpnClient & { dev: MockControls } {
  const now = options.now ?? (() => Date.now());
  const connectDelay = options.connectDelay ?? 1600;
  const listeners = new Set<() => void>();
  const timers = new Set<ReturnType<typeof setTimeout>>();
  let connectTimer: ReturnType<typeof setTimeout> | null = null;
  let scenario = load(STORE_SCENARIO, DEFAULT_SCENARIO);
  let maskedKey = maskKey(DEMO_KEY);
  let pings: Record<string, MockPing> = {};
  let probeRun = 0;

  let snap: Snapshot = {
    key: null,
    subscription: null,
    list: { status: 'loading', refreshing: false, best: null, sections: [] },
    latency: {},
    selectedId: null,
    connection: { state: 'off', since: null, error: null },
    update: null,
    settings: load(STORE_SETTINGS, DEFAULT_SETTINGS),
    lockdown: false,
  };

  function set(patch: Partial<Snapshot>) {
    snap = { ...snap, ...patch };
    listeners.forEach((l) => {
      l();
    });
  }

  function later(ms: number, fn: () => void) {
    const id = setTimeout(() => {
      timers.delete(id);
      fn();
    }, ms);
    timers.add(id);
  }

  function setConnection(patch: Partial<Snapshot['connection']>) {
    set({ connection: { ...snap.connection, ...patch } });
  }

  function probe(visible: string[] = []) {
    const run = ++probeRun;
    const all = Object.keys(pings);
    const ids = [...all.filter((id) => visible.includes(id)), ...all.filter((id) => !visible.includes(id))];
    set({ latency: Object.fromEntries(ids.map((id) => [id, { state: 'checking' }])) });
    ids.forEach((id, i) => {
      later(400 + i * 90, () => {
        if (run !== probeRun) return;
        const ping = pings[id];
        const result: Latency = ping == null ? { state: 'down' } : typeof ping === 'number' ? { state: 'ok', ms: ping } : { state: 'ok', ...ping };
        set({ latency: { ...snap.latency, [id]: result } });
      });
    });
  }

  function applyScenario() {
    const t = now();
    const list = mockList(scenario.list);
    pings = list.pings;
    const ids = new Set(Object.keys(pings));
    set({
      key: scenario.hasKey ? { masked: maskedKey } : null,
      subscription: scenario.hasKey ? subscriptionFor(scenario.subscription, t) : null,
      list: { status: scenario.list === 'loading' ? 'loading' : 'ready', refreshing: false, best: list.best, sections: list.sections },
      selectedId: snap.selectedId && ids.has(snap.selectedId) ? snap.selectedId : null,
      update: scenario.update ? FAKE_UPDATE : null,
    });
    probe();
  }

  function finishConnect(outcome: ConnectOutcome) {
    connectTimer = null;
    const { apps, sites } = snap.settings;
    const split = (choice: Choice) => (chosen(choice).length ? splitOf(choice) : null);
    if (outcome === 'ok') setConnection({ state: 'on', since: snap.connection.since ?? now(), error: null, apps: split(apps), sites: split(sites) });
    else setConnection({ state: 'off', since: null, error: outcome });
  }

  function startConnect() {
    if (connectTimer) clearTimeout(connectTimer);
    const selected = snap.selectedId ?? 'best';
    const down = snap.latency[selected]?.state === 'down';
    const outcome: ConnectOutcome = down ? 'serverDown' : scenario.connect;
    if (outcome === 'permission') {
      setConnection({ state: 'off', since: null, error: 'permission' });
      return;
    }
    setConnection({ state: 'connecting', since: null, error: null });
    connectTimer = setTimeout(() => {
      finishConnect(outcome);
    }, connectDelay);
  }

  function stop() {
    if (connectTimer) clearTimeout(connectTimer);
    connectTimer = null;
    set({ connection: { state: 'off', since: null, error: null } });
  }

  const client: VpnClient & { dev: MockControls } = {
    getSnapshot: () => snap,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },

    submitKey(key) {
      return new Promise((resolve) => {
        later(900, () => {
          const error = mockCheckKey(key);
          if (!error) {
            maskedKey = maskKey(key.trim());
            scenario = { ...scenario, hasKey: true };
            save(STORE_SCENARIO, scenario);
            applyScenario();
          }
          resolve(error);
        });
      });
    },
    async copyKey() {
      try {
        await navigator.clipboard.writeText(DEMO_KEY);
        return true;
      } catch {
        return false;
      }
    },
    async copyReport() {
      try {
        await navigator.clipboard.writeText(`ABS VPN ${__APP_VERSION__}`);
        return true;
      } catch {
        return false;
      }
    },

    connect: startConnect,
    disconnect: stop,
    select(serverId) {
      if (serverId === snap.selectedId) return;
      set({ selectedId: serverId });
      if (snap.connection.state !== 'off') startConnect();
    },
    refresh() {
      if (!snap.key || snap.list.refreshing) return;
      set({ list: { ...snap.list, refreshing: true } });
      later(1200, () => {
        applyScenario();
        if (snap.subscription) set({ subscription: { ...snap.subscription, updatedAt: now() } });
      });
    },
    checkLatency(visible, force) {
      // Сценарий проверяет список сам; здесь — только просьба человека.
      if (force) probe(visible);
    },
    onKeyLink() {
      return () => undefined;
    },
    releaseBlock: stop,
    signIn: startConnect,
    allowBackground() {
      if (snap.connection.error === 'battery') setConnection({ error: null });
    },
    // В браузере рабочего стола нет: видно, что скажет экран, когда поставить не вышло.
    addWidget: () => Promise.resolve(false),
    grantPermission() {
      scenario = { ...scenario, connect: scenario.connect === 'permission' ? 'ok' : scenario.connect };
      startConnect();
    },

    installedApps() {
      const { except, only } = snap.settings.apps;
      const computer = typeof window !== 'undefined' && detectPlatform() === 'windows';
      const added = [...except, ...only].includes(MOCK_ADDED.id);
      return Promise.resolve([...MOCK_APPS, ...(computer ? MOCK_PC_APPS : []), ...(added ? [MOCK_ADDED] : [])]);
    },
    appIcons() {
      return Promise.resolve({});
    },
    pickApp() {
      return Promise.resolve({ added: MOCK_ADDED });
    },
    siteDomain: (input) => Promise.resolve(mockSiteDomain(input)),

    installUpdate() {
      fakeInstall((update) => {
        if (scenario.update) set({ update });
      });
    },

    updateSettings(patch) {
      const choice = ({ apps, sites }: Settings) => JSON.stringify([apps, sites]);
      const before = choice(snap.settings);
      const settings = { ...snap.settings, ...patch };
      save(STORE_SETTINGS, settings);
      set({ settings });
      // Как настоящий VPN: новый выбор приложений или сайтов — недолгое «Подключение».
      if (choice(settings) !== before && snap.connection.state !== 'off') startConnect();
    },

    dev: {
      fakeData: true,
      getScenario: () => scenario,
      setScenario(patch) {
        scenario = { ...scenario, ...patch };
        save(STORE_SCENARIO, scenario);
        if (!scenario.hasKey) stop();
        applyScenario();
      },
      dropConnection(kind) {
        if (snap.connection.state === 'off') return;
        if (connectTimer) clearTimeout(connectTimer);
        connectTimer = null;
        setConnection(DROPS[kind]);
      },
      recheck() {
        probe();
      },
      route(host) {
        if (!host.includes('.')) return Promise.resolve('host');
        const direct = host.endsWith('.ru');
        const text = direct ? '{"domain":["geosite:category-ru"],"outboundTag":"direct"}' : null;
        return Promise.resolve({
          host,
          no_address: false,
          hits: [
            { kind: 'site', exit: direct ? 'direct' : 'vpn', tag: direct ? 'direct' : 'proxy', rule: direct ? 3 : null, text },
            { kind: 'quic', exit: 'block', tag: 'block', rule: 5, text: '{"protocol":["quic"],"outboundTag":"block"}' },
            { kind: 'torrent', exit: 'block', tag: 'block', rule: 2, text: '{"protocol":["bittorrent"],"outboundTag":"block"}' },
          ],
        });
      },
    },
  };

  applyScenario();
  if (snap.key && snap.settings.autoConnect) startConnect();
  return client;
}
