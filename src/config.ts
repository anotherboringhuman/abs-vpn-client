// Настройки из config/app.json. Тот же файл читает Rust (crates/abs-core/src/config.rs):
// поменяли поля там — поменяйте типы здесь, иначе не соберётся.
import raw from '../config/app.json';

export interface Localized {
  ru: string;
  en: string;
}

export interface AppConfig {
  name: string;
  applicationId: string;
  /** `{version}` подставляется версией приложения. */
  userAgent: string;
  subscriptionHosts: string[];
  oldSubscriptionHosts: string[];
  /** Подписанный файл с доменами и последней версией: читает его только Rust. */
  updates: { publicKey: string; places: string[]; downloads: string[] };
  links: {
    getKey: string;
    site: string;
    support: string;
    privacy: string;
    offer: string;
  };
  bestLocation: Localized & { match: string };
  defaultSection: Localized;
  sections: (Localized & { id: string; match: string })[];
  markers: (Localized & { id: string; emoji: string[] })[];
  /** Правила для сайтов вместо правил панели: применяет их только Rust (crates/abs-core/src/routing.rs). */
  routing: {
    id: string;
    word?: string;
    marker?: string;
    directSites: string[];
    directIp: string[];
    proxySites: string[];
    proxyIp: string[];
    blockSites: string[];
    blockIp: string[];
    blockTorrents: boolean;
  }[];
  /** Раздел `dns` ядра вместо присланного панелью: применяет его только Rust, там же. */
  dns: Record<string, unknown>;
  /** Замены категорий геобаз: `geoip:ru` → `geoip:direct`. */
  geoAliases: Record<string, string>;
  probe: { url: string; timeoutSec: number; parallel: number };
}

export const config: AppConfig = raw;

/** Пути полей с `TODO` или пустых, например `links.support`. */
export function todoFields(value: unknown, path = ''): string[] {
  if (typeof value === 'string') {
    return value.trim() === '' || value.includes('TODO') ? [path] : [];
  }
  if (Array.isArray(value)) {
    return value.flatMap((item, i) => todoFields(item, `${path}[${i}]`));
  }
  if (value !== null && typeof value === 'object') {
    return Object.entries(value).flatMap(([key, item]) => todoFields(item, path ? `${path}.${key}` : key));
  }
  return [];
}
