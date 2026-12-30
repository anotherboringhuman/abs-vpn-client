// Запись трафика встроенным в Windows «Монитором пакетов» (pktmon) и её разбор: что ушло
// с настоящего сетевого адаптера в интернет. Нужна живой проверке (scripts/live-test.mjs).
// Адреса наружу не отдаются: вызывающий получает протоколы, порты и количество.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

/** Адрес в одном виде: IPv4 как есть, IPv6 — восемь групп без сокращений. */
export function normalizeIp(text) {
  const address = text.split('%')[0].toLowerCase();
  if (net.isIPv4(address)) return address;
  const v4 = /^(.*:)(\d+)\.(\d+)\.(\d+)\.(\d+)$/.exec(address);
  const full = v4 ? `${v4[1]}${((+v4[2] << 8) | +v4[3]).toString(16)}:${((+v4[4] << 8) | +v4[5]).toString(16)}` : address;
  const [head, tail] = full.split('::');
  const left = head ? head.split(':') : [];
  const right = tail ? tail.split(':') : [];
  const middle = full.includes('::') ? Array(8 - left.length - right.length).fill('0') : [];
  return [...left, ...middle, ...right].map((group) => parseInt(group, 16).toString(16)).join(':');
}

/** Локальная сеть и рассылки: то же, что разрешает Kill Switch. */
export function isLocal(ip) {
  if (net.isIPv4(ip)) {
    const [a, b] = ip.split('.').map(Number);
    return a === 0 || a === 10 || a === 127 || (a === 172 && b >= 16 && b < 32) || (a === 192 && b === 168) || (a === 169 && b === 254) || (a >= 224 && a < 240) || ip === '255.255.255.255';
  }
  const first = parseInt(ip.split(':')[0], 16);
  return ip === '0:0:0:0:0:0:0:0' || (first & 0xfe00) === 0xfc00 || (first & 0xffc0) === 0xfe80 || first >> 8 === 0xff;
}

const NAMES = { 1: 'ICMP', 6: 'TCP', 17: 'UDP', 58: 'ICMPv6' };

/** Что это за пакет TCP. `total` — длина пакета IP, 0 бывает у больших данных. «Отказ» (RST) — пустой. */
function tcpKind(data, offset, total) {
  if (data.length < offset + 14) return null;
  const flags = data[offset + 13];
  const [fin, syn, rst, ack] = [1, 2, 4, 16].map((bit) => (flags & bit) !== 0);
  if (syn && !ack) return 'новое соединение';
  if (total === 0 || total > offset + (data[offset + 12] >> 4) * 4) return 'данные';
  return rst ? 'отказ' : fin ? 'закрытие' : 'подтверждение';
}

/** Сколько в пакете TCP данных. `null` — неизвестно. */
function tcpSize(data, offset, total) {
  return data.length < offset + 13 || !total ? null : Math.max(0, total - offset - (data[offset + 12] >> 4) * 4);
}

function parseIp(data) {
  const version = data[0] >> 4;
  let protocol, src, dst, offset, total;
  if (version === 4 && data.length >= 20) {
    protocol = data[9];
    src = data.subarray(12, 16).join('.');
    dst = data.subarray(16, 20).join('.');
    offset = (data[0] & 15) * 4;
    total = data.readUInt16BE(2);
  } else if (version === 6 && data.length >= 40) {
    const text = (at) => Array.from({ length: 8 }, (_, i) => data.readUInt16BE(at + i * 2).toString(16)).join(':');
    protocol = data[6];
    total = data.readUInt16BE(4) && data.readUInt16BE(4) + 40;
    src = text(8);
    dst = text(24);
    offset = 40;
    // Дополнительные заголовки IPv6: у рассылок перед ICMPv6 стоит «hop-by-hop».
    while ([0, 43, 60].includes(protocol) && data.length >= offset + 8) {
      protocol = data[offset];
      offset += (data[offset + 1] + 1) * 8;
    }
  } else return null;
  const ports = [6, 17].includes(protocol) && data.length >= offset + 4;
  return {
    src,
    dst,
    protocol: NAMES[protocol] ?? String(protocol),
    from: ports ? data.readUInt16BE(offset) : null,
    port: ports ? data.readUInt16BE(offset + 2) : null,
    type: protocol === 58 && data.length > offset ? data[offset] : null,
    kind: protocol === 6 ? tcpKind(data, offset, total) : null,
    size: protocol === 6 ? tcpSize(data, offset, total) : null,
  };
}

/** Пакеты из файла pcapng: время (мс), откуда, куда, протокол, порт назначения. */
export function parsePcapng(buffer) {
  const packets = [];
  let unknown = 0;
  let links = [];
  for (let at = 0; at + 12 <= buffer.length; ) {
    const type = buffer.readUInt32LE(at);
    const size = buffer.readUInt32LE(at + 4);
    if (size < 12 || at + size > buffer.length) break;
    if (type === 0x0a0d0d0a) links = [];
    if (type === 1) {
      const link = { type: buffer.readUInt16LE(at + 8), unit: 1e-3 };
      for (let o = at + 16; o + 4 <= at + size - 4; ) {
        const code = buffer.readUInt16LE(o);
        const length = buffer.readUInt16LE(o + 2);
        if (code === 0) break;
        if (code === 9) {
          const value = buffer[o + 4];
          link.unit = 1000 * (value & 0x80 ? 2 ** -(value & 0x7f) : 10 ** -value);
        }
        o += 4 + Math.ceil(length / 4) * 4;
      }
      links.push(link);
    }
    if (type === 6) {
      const link = links[buffer.readUInt32LE(at + 8)] ?? { type: 1, unit: 1e-3 };
      const time = (buffer.readUInt32LE(at + 12) * 2 ** 32 + buffer.readUInt32LE(at + 16)) * link.unit;
      const data = buffer.subarray(at + 28, at + 28 + buffer.readUInt32LE(at + 20));
      let ip = null;
      if (link.type === 1 && data.length > 14) {
        let kind = data.readUInt16BE(12);
        let start = 14;
        if (kind === 0x8100 && data.length > 18) { kind = data.readUInt16BE(16); start = 18; }
        if (kind === 0x0800 || kind === 0x86dd) ip = data.subarray(start);
      } else if (link.type === 101) ip = data;
      else unknown += 1;
      const packet = ip?.length ? parseIp(ip) : null;
      if (packet) packets.push({ time, ...packet });
    }
    at += size;
  }
  return { packets, unknown };
}

/** Обмен с соседями по сети: без него компьютер теряет адрес, в интернет он не уходит. */
const isNeighbour = (p) => p.protocol === 'ICMPv6' && [130, 131, 132, 133, 134, 135, 136, 137, 143].includes(p.type);

/** Пакеты, которые ушли с адресов `own` в интернет или к DNS роутера. */
export function outgoing(packets, own) {
  const mine = new Set(own.map(normalizeIp));
  return packets.filter((p) => mine.has(p.src) && !mine.has(p.dst) && !isNeighbour(p) && (!isLocal(p.dst) || p.port === 53 || p.port === 853));
}

const flow = (p) => `${p.src} ${p.from} ${p.dst} ${p.port}`;

/** Когда компьютер открыл соединение, к которому относится пакет. `null` — раньше начала записи. */
export function openings(packets) {
  const times = new Map();
  for (const p of packets) if (p.kind === 'новое соединение') times.set(flow(p), Math.min(times.get(flow(p)) ?? Infinity, p.time));
  return (p) => times.get(flow(p)) ?? null;
}

/**
 * Из `found` — последние пакеты соединений ядра, которые Windows закрывает вместе с ним. Список его
 * портов снимают чуть раньше, и только что открытых соединений в нём нет.
 *
 * Это только пустые пакеты (закрытие, отказ и подтверждение) соединений, которые открыты на глазах
 * у записи, пока VPN работал с Kill Switch, а ядро было живо (`since`–`until`): тогда выйти мимо VPN
 * могли только ядро и служба. Данные, новые соединения и всё, что открыто до VPN или после гибели
 * ядра, сюда не попадает: это утечка.
 */
export function lastWords(packets, found, since, until) {
  const opened = openings(packets);
  return found.filter((p) => ['закрытие', 'отказ', 'подтверждение'].includes(p.kind) && opened(p) !== null && opened(p) >= since && opened(p) < until);
}

/** «TCP 443 × 3, UDP 53 × 1»: для отчёта, без адресов. `more` добавляет подробности о пакете. */
export function summary(packets, more = () => '') {
  const counts = new Map();
  for (const p of packets) {
    const name = p.port === null ? p.protocol : `${p.protocol} ${p.port}`;
    const key = [name, more(p)].filter(Boolean).join(' ');
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  return [...counts].sort((a, b) => b[1] - a[1]).slice(0, 8).map(([key, n]) => `${key} × ${n}`).join(', ');
}

function pktmon(...args) {
  const { status, stdout, stderr } = spawnSync('pktmon.exe', args, { windowsHide: true });
  if (status !== 0) throw new Error(`pktmon ${args[0]}: код ${status} ${String(stdout ?? '')}${String(stderr ?? '')}`.trim().slice(0, 300));
}

/** Начинает запись на сетевых адаптерах. Нужны права администратора. */
export function startCapture() {
  // Прошлая проверка могла оборваться, не остановив запись.
  spawnSync('pktmon.exe', ['stop'], { windowsHide: true });
  // Чужие фильтры скрыли бы от нас часть пакетов.
  pktmon('filter', 'remove');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'abs-capture-'));
  const etl = path.join(dir, 'capture.etl');
  pktmon('start', '--capture', '--comp', 'nics', '--pkt-size', '96', '--file-size', '256', '--file-name', etl);
  return {
    /** Останавливает запись и разбирает её. Файлы с адресами сразу удаляются. */
    stop() {
      try {
        pktmon('stop');
        const out = path.join(dir, 'capture.pcapng');
        pktmon('etl2pcap', etl, '--out', out);
        return parsePcapng(fs.readFileSync(out));
      } finally {
        spawnSync('pktmon.exe', ['stop'], { windowsHide: true });
        fs.rmSync(dir, { recursive: true, force: true });
      }
    },
  };
}

/**
 * Из `found` — отказы, которыми сама Windows отвечает серверу, когда он пишет в соединение, которого
 * уже нет. В них нет данных, и ни одна программа их не отправляла. Засчитываем, только если пакет
 * сервера пришёл не раньше секунды до отказа.
 */
export function refusals(packets, found) {
  const back = (p) => `${p.dst} ${p.port} ${p.src} ${p.from}`;
  const asked = new Map();
  for (const p of packets) if (p.protocol === 'TCP') asked.set(flow(p), [...(asked.get(flow(p)) ?? []), p.time]);
  return found.filter((p) => p.kind === 'отказ' && (asked.get(back(p)) ?? []).some((time) => time <= p.time && time >= p.time - 1000));
}
