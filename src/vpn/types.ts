// Всё, что интерфейс знает о VPN и подписке. Экраны работают только через VpnClient:
// в приложении — native.ts (ключ, подписка и подключение настоящие),
// в браузере (npm run dev) и в тестах — заглушка mock.ts.
// Интерфейс ничего не решает сам: он рисует снимок состояния и вызывает методы.

export type ConnectionState = 'off' | 'connecting' | 'on';

/** Ошибки подключения на главной. Тексты — `home.error.<код>` в локалях. */
export type VpnErrorCode =
  | 'offline'
  | 'serverDown'
  | 'expired'
  | 'traffic'
  | 'devices'
  | 'otherVpn'
  /** Служба Windows не отвечает или приложение повреждено. */
  | 'service'
  | 'permission'
  /** Android остановил VPN: просим один раз снять ограничение батареи. */
  | 'battery'
  /** Сеть просит войти на своей странице (Wi-Fi в кафе): VPN ждёт входа. */
  | 'portal'
  /** Интернет закрыт до восстановления VPN: Kill Switch или запрет в настройках Android. */
  | 'blocked';

/** Ошибки проверки ключа на экране «Ключ». Тексты — `key.error.<код>`. */
export type KeyErrorCode = 'invalid' | 'notFound' | 'offline' | 'devices' | 'unavailable';

export type Protocol = 'vless' | 'hysteria2' | 'trojan' | 'shadowsocks' | 'vmess';

export interface Server {
  id: string;
  /** Название из подписки без флага, меток и хвоста `^~2~^`, например «Германия LTE». */
  name: string;
  /** ISO-код страны в нижнем регистре или null, если флага в названии нет. */
  country: string | null;
  protocol: Protocol | null;
  /** id меток из config/app.json → markers. */
  markers: string[];
  /** Сервер выбирается сам из нескольких. */
  balancer: boolean;
}

export interface Section {
  id: string;
  /** id секции из config/app.json → sections или subsections; null — «Все локации» или незнакомая секция. */
  known: string | null;
  /** Текст заголовка как в подписке, если секция незнакомая. Пусто — «Все локации». */
  title: string;
  servers: Server[];
}

export type Latency =
  | { state: 'checking' }
  /** protocol — у сервера, который ответил: у балансера он может отличаться от первого. */
  | { state: 'ok'; ms: number; protocol?: Protocol | null }
  | { state: 'down' };

export interface Subscription {
  /** Unix-время в мс, до которого действует подписка; null — без срока (`expire=0`). */
  expiresAt: number | null;
  /** Когда подписка последний раз скачана, мс. */
  updatedAt: number;
  /** Когда обновится трафик, мс (`subscription-refill-date`). */
  trafficRefillAt: number | null;
  /** Закончился трафик или лимит устройств (по заголовкам панели). Закончившийся срок — по expiresAt. */
  limit: 'traffic' | 'devices' | null;
}

/** except — «Все, кроме выбранных», only — «Только выбранные». */
export type ChoiceMode = 'except' | 'only';

/**
 * Что идёт через VPN: `Apps` в crates/abs-core/src/apps.rs и `Sites` в sites.rs. У каждого режима
 * свой список, а локации общие.
 */
export interface Choice {
  mode: ChoiceMode;
  except: string[];
  only: string[];
  /** Своя локация: id сервера, «Лучшая локация» — id её элемента. */
  places: Record<string, string>;
}

/** Имена пакетов Android или программы Windows. */
export type Apps = Choice;
/** Сервисы из config/services.json и свои домены. */
export type Sites = Choice;

/** Сколько приложений или сайтов выбрано: в настройках или на самом деле, на работающем VPN. */
export interface ChoiceSplit {
  mode: ChoiceMode;
  count: number;
  /** Сколько из них идёт через свою локацию. */
  placed: number;
}

export interface InstalledApp {
  /** Имя пакета Android или программа Windows: папка, файл, семейство из Microsoft Store. */
  id: string;
  name: string;
  /** Windows: где лежит приложение, которое человек добавил сам. */
  path?: string;
  /** Windows: на диске его сейчас нет. */
  missing?: boolean;
  /** Windows: какое приложение из списка его запустило, если само оно в список не входит. */
  from?: string;
  /** Windows: внутри него лежат игры, и отмечаются они отдельными строками. */
  gamesApart?: boolean;
}

/** Чем кончилось «Добавить приложение». refused — это не приложение или сам ABS VPN. */
export type PickedApp = { added: InstalledApp } | 'cancelled' | 'refused';

export type Theme = 'system' | 'light' | 'dark';
/** Виджеты Android: plugins/abs-vpn/android, Widgets.kt. */
export type WidgetKind = 'button' | 'status';
/** Цвета интерфейса: src/design/palettes.css. */
export type Palette = 'classic' | 'ocean' | 'forest' | 'lilac' | 'amber' | 'rose';
export type LanguageSetting = 'system' | 'ru' | 'en';

export interface Settings {
  autoConnect: boolean;
  killSwitch: boolean;
  launchAtStartup: boolean;
  theme: Theme;
  palette: Palette;
  /** Кнопка «Обновить подписку» на главной. */
  refreshOnHome: boolean;
  /** Компьютер: список серверов на главной, вкладки «Серверы» нет. */
  serversOnHome: boolean;
  /** Список серверов одним рядом, быстрые сверху. */
  sortByPing: boolean;
  /** Чего нет в списке серверов: id категорий из src/state/servers.ts. */
  hiddenServers: string[];
  language: LanguageSetting;
  apps: Apps;
  sites: Sites;
}

/** Новая версия: available → downloading → installing (окно системы). */
export interface AppUpdate {
  version: string;
  phase: 'available' | 'downloading' | 'installing' | 'permission' | 'failed';
  /** Сколько скачано, 0–100. */
  percent: number;
}

export interface Snapshot {
  /** Ключ без секретов: только для показа. null — ключа нет, нужен экран «Ключ». */
  key: { masked: string } | null;
  subscription: Subscription | null;
  list: {
    /** loading — подписки ещё нет совсем; при обновлении старый список остаётся. */
    status: 'loading' | 'ready';
    refreshing: boolean;
    /** «Лучшая локация». */
    best: Server | null;
    sections: Section[];
  };
  latency: Readonly<Record<string, Latency>>;
  /** Выбранный сервер; null — «Лучшая локация». */
  selectedId: string | null;
  connection: {
    state: ConnectionState;
    /** Начало сессии для таймера, мс. Смена сервера внутри балансера его не сбрасывает. */
    since: number | null;
    error: VpnErrorCode | null;
    /** Интернет закрыт (`blocked`), а VPN выключен: почему он не включился. */
    reason?: VpnErrorCode | null;
    /** Какие приложения сейчас идут мимо VPN или только через него; null — через VPN идут все. */
    apps?: ChoiceSplit | null;
    /** То же о сайтах. */
    sites?: ChoiceSplit | null;
  };
  /** Android: включено «Блокировать соединения без VPN» (по последнему ответу системы). */
  lockdown: boolean;
  /** Доступна новая версия приложения. */
  update: AppUpdate | null;
  settings: Settings;
}

export interface VpnClient {
  getSnapshot: () => Snapshot;
  /** Возвращает функцию отписки. */
  subscribe: (listener: () => void) => () => void;

  /** Проверить и сохранить ключ. Старый ключ работает, пока новый не проверен. */
  submitKey(key: string): Promise<KeyErrorCode | null>;
  /** Скопировать ключ в буфер. Сам ключ интерфейсу не отдаётся. */
  copyKey(): Promise<boolean>;
  /** Скопировать отчёт для поддержки: версии, состояние, последние события. Без ключа и адресов. */
  copyReport(): Promise<boolean>;

  connect(): void;
  /** Отключить или отменить подключение. */
  disconnect(): void;
  /** null — «Лучшая локация». При включённом VPN переподключает сразу. */
  select(serverId: string | null): void;
  refresh(): void;
  /**
   * Проверить задержку серверов. visible — id строк на экране: они проверяются первыми.
   * force — попросил человек; иначе не чаще раза в минуту, новые серверы — сразу.
   */
  checkLatency(visible: string[], force: boolean): void;
  /** Ссылка absvpn:// с ключом: при запуске и пока приложение открыто. Возвращает функцию отписки. */
  onKeyLink(listener: (key: string) => void): () => void;
  /** Снять блокировку Kill Switch и отключиться. Android: открыть настройку, которая её держит. */
  releaseBlock(): void;
  /** Приостановить VPN и открыть страницу входа в сеть. После входа VPN включится сам. */
  signIn(): void;
  /** Android: дать разрешение на VPN и подключиться. */
  grantPermission(): void;
  /** Android: разрешить приложению работать в фоне (снять ограничение батареи). */
  allowBackground(): void;
  /** Android: предложить поставить виджет. `false` — рабочий стол так не умеет, ставят из его меню. */
  addWidget(kind: WidgetKind): Promise<boolean>;

  /** Скачать новую версию и запустить установку. Ход — в `Snapshot.update`. */
  installUpdate(): void;

  /** Приложения телефона или компьютера; null — список не прочитался. */
  installedApps(): Promise<InstalledApp[] | null>;
  /** Значки приложений: id → картинка data:. Чего не прочитать, того в ответе нет. */
  appIcons(ids: string[]): Promise<Record<string, string>>;
  /** Windows: выбрать файл приложения, которого нет в списке. */
  pickApp(): Promise<PickedApp>;
  /** Домен из того, что ввёл человек, хоть из ссылки целиком; null — это не адрес сайта. */
  siteDomain(input: string): Promise<string | null>;

  updateSettings(patch: Partial<Settings>): void;
}
