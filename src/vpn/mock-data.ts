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

function s(id: string, name: string, country: string, protocol: Server['protocol'], markers: string[], ping: MockPing): MockServer {
  return { id, name, country, protocol, markers, ping };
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

/** Длинный список, как в настоящей подписке: 72 сервера и «Лучшая локация». */
const LONG: typeof EXTENDED = [
  { known: null, title: '', servers: [0, 1, 2, 3, 4].flatMap((n) => DESIGN_ALL.map((d) => copy(d, n))) },
  { known: 'mobile', title: 'Для моб. интернета', servers: [5, 6].flatMap((n) => DESIGN_ALL.map((d) => copy(d, n))).concat(DESIGN_ALL.slice(0, 2).map((d) => copy(d, 7))) },
];

function copy(d: MockServer, n: number): MockServer {
  const ms = typeof d.ping === 'number' ? d.ping + n * 3 : 0;
  // Каждый седьмой недоступен, у каждого пятого отвечает запасной сервер на другом протоколе.
  const seq = n * 10 + DESIGN_ALL.indexOf(d);
  const ping: MockPing = seq % 7 === 6 ? null : seq % 5 === 4 ? { ms, protocol: 'trojan' } : ms;
  return { ...d, id: `${d.id}-${n}`, name: n ? `${d.name} ${n + 1}` : d.name, ping };
}

export interface MockList {
  best: Server | null;
  sections: Section[];
  pings: Record<string, MockPing>;
}

function strip({ id, name, country, protocol, markers }: MockServer): Server {
  return { id, name, country, protocol, markers };
}

export function mockList(preset: ListPreset): MockList {
  if (preset === 'loading' || preset === 'empty') return { best: null, sections: [], pings: {} };
  const groups = preset === 'design' ? [{ known: null, title: '', servers: DESIGN_ALL }] : preset === 'long' ? LONG : EXTENDED;
  const pings: Record<string, MockPing> = { [BEST.id]: BEST.ping };
  const sections = groups.map((g, i) => {
    for (const server of g.servers) pings[server.id] = server.ping;
    return { id: `section-${i}`, known: g.known, title: g.title, servers: g.servers.map(strip) };
  });
  return { best: strip(BEST), sections, pings };
}
