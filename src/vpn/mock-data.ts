// Ненастоящие серверы для этапа 2. Набор «design» повторяет макет из design/static,
// чтобы скриншоты можно было сверить один в один. Названия — как они придут из подписки.
import type { InstalledApp, Section, Server } from './types';

/** Приложения «телефона» для экрана «Приложения». */
export const MOCK_APPS: InstalledApp[] = [
  'Авито', 'Банк', 'Браузер', 'Галерея', 'Госуслуги', 'Диктофон', 'Заметки', 'Калькулятор', 'Календарь', 'Камера', 'Карты',
  'Магазин приложений с очень длинным названием', 'Мессенджер', 'Музыка', 'Настройки', 'Погода', 'Почта', 'Такси', 'Файлы',
  'Chrome', 'Instagram', 'Telegram', 'YouTube',
].map((name, i) => ({ id: `app.demo${i}`, name }));

/** На «компьютере» есть ещё игры и помощники. */
export const MOCK_PC_APPS: InstalledApp[] = [
  { id: 'C:\\Steam\\', name: 'Steam', gamesApart: true },
  { id: 'C:\\Steam\\steamapps\\common\\Portal\\', name: 'Portal' },
  { id: 'C:\\WebView2\\', name: 'Microsoft Edge WebView2', path: 'C:\\WebView2\\', from: 'Telegram' },
];

/** Приложение, которого в списке не было: человек добавил его сам. */
export const MOCK_ADDED: InstalledApp = { id: 'D:\\Games\\Моя игра\\', name: 'Моя игра', path: 'D:\\Games\\Моя игра\\' };

export type ListPreset = 'design' | 'extended' | 'long' | 'loading' | 'empty';

/** Задержка в мс, вместе с протоколом ответившего сервера (балансер) или null — не отвечает. */
export type MockPing = number | { ms: number; protocol: Server['protocol'] } | null;

interface MockServer extends Server {
  ping: MockPing;
}

function s(id: string, name: string, country: string, protocol: Server['protocol'], markers: string[], ping: MockPing, balancer = false): MockServer {
  return { id, name, country, protocol, markers, balancer, ping };
}

export const BEST: MockServer = s('best', 'Лучшая локация', 'nl', 'vless', [], 31);

const DESIGN_ALL: MockServer[] = [
  s('nl', 'Нидерланды', 'nl', 'vless', ['gemini', 'torrent'], 24),
  s('de', 'Германия', 'de', 'hysteria2', ['gemini'], 31),
  s('fi', 'Финляндия', 'fi', 'vless', ['gemini', 'torrent'], 38),
  s('pl', 'Польша', 'pl', 'vless', ['torrent'], 42),
  s('se', 'Швеция', 'se', 'hysteria2', ['gemini'], 45),
  s('fr', 'Франция', 'fr', 'vless', ['gemini'], 52),
  s('gb', 'Великобритания', 'gb', 'hysteria2', ['gemini'], 58),
  s('tr', 'Турция', 'tr', 'vless', ['torrent'], 67),
  s('kz', 'Казахстан', 'kz', 'hysteria2', [], 89),
  s('us', 'США', 'us', 'vless', ['gemini', 'torrent'], 112),
];

/** Всё, чего нет в макете: два сервера одной страны, недоступный, секции, длинное название. */
const EXTENDED: { known: string | null; title: string; servers: MockServer[] }[] = [
  {
    known: null,
    title: '',
    servers: [
      ...DESIGN_ALL.slice(0, 4),
      s('pl2', 'Польша 2', 'pl', 'trojan', [], 47),
      s('nl2', 'Нидерланды 2', 'nl', 'vless', ['gemini'], null),
      ...DESIGN_ALL.slice(4),
      s('ae', 'ОАЭ Дубай, резервный канал для длинного названия', 'ae', 'vless', ['gemini', 'torrent'], 143),
    ],
  },
  {
    known: 'mobile',
    title: 'Для моб. интернета',
    servers: [s('de-lte', 'Германия LTE', 'de', 'vless', ['gemini'], 36), s('fi-lte', 'Финляндия LTE', 'fi', 'vless', [], 41)],
  },
  {
    known: null,
    title: 'Тестовые',
    servers: [s('ru-test', 'Россия', 'ru', 'vless', [], 12)],
  },
];

const LTE = DESIGN_ALL.filter((d) => ['de', 'pl', 'us'].includes(d.id));

/** Длинный список: те же секции, что в настоящей подписке. */
const LONG: typeof EXTENDED = [
  { known: null, title: '', servers: LTE.map((d) => copy(d, 0, { name: `${d.name} LTE`, protocol: 'vless', balancer: true })) },
  { known: 'fast', title: 'Быстрые локации', servers: DESIGN_ALL.map((d) => copy(d, 1, { protocol: 'vless', balancer: true })) },
  { known: 'hysteria', title: '', servers: DESIGN_ALL.slice(0, 6).map((d) => copy(d, 2, { protocol: 'hysteria2' })) },
  { known: 'mobile', title: 'Для моб. интернета', servers: LTE.flatMap((d) => [1, 2, 3, 4].map((n) => copy(d, 2 + n, { name: `LTE №${n} | ${d.name}`, protocol: 'vless' }))) },
  { known: 'backup', title: 'Резервные локации', servers: ['TLS', 'WS', 'XHTTP', 'GRPC'].map((kind, i) => copy(LTE[0] ?? BEST, 7 + i, { name: `Германия | ${kind}`, protocol: 'trojan' })) },
  { known: 'other', title: 'Прочие локации', servers: [11, 12].flatMap((n) => DESIGN_ALL.map((d) => copy(d, n, n === 12 ? { name: `${d.name} 2` } : {}))) },
];

function copy(d: MockServer, n: number, own: Partial<MockServer> = {}): MockServer {
  const ms = typeof d.ping === 'number' ? d.ping + n * 3 : 0;
  // Каждый седьмой недоступен, у каждого пятого отвечает запасной сервер на другом протоколе.
  const seq = n * 10 + DESIGN_ALL.indexOf(d);
  const ping: MockPing = seq % 7 === 6 ? null : seq % 5 === 4 ? { ms, protocol: 'trojan' } : ms;
  return { ...d, id: `${d.id}-${n}`, ping, ...own };
}

export interface MockList {
  best: Server | null;
  sections: Section[];
  pings: Record<string, MockPing>;
}

function strip({ id, name, country, protocol, markers, balancer }: MockServer): Server {
  return { id, name, country, protocol, markers, balancer };
}

export function mockList(preset: ListPreset): MockList {
  if (preset === 'loading' || preset === 'empty') return { best: null, sections: [], pings: {} };
  const groups = preset === 'design' ? [{ known: null, title: '', servers: DESIGN_ALL }] : preset === 'long' ? LONG : EXTENDED;
  const pings: Record<string, MockPing> = { [BEST.id]: BEST.ping };
  const sections = groups.map((g, i) => {
    for (const server of g.servers) pings[server.id] = server.ping;
    // Настоящие id — у набора «long»: так их даёт Rust.
    return { id: preset === 'long' ? (g.known ?? 'all') : `section-${i}`, known: g.known, title: g.title, servers: g.servers.map(strip) };
  });
  return { best: strip(BEST), sections, pings };
}
