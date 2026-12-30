import { describe, expect, it } from 'vitest';
import { isLocal, lastWords, normalizeIp, outgoing, parsePcapng, refusals, summary } from './lib-capture.mjs';

const block = (type, body) => {
  const size = 12 + body.length;
  const head = Buffer.alloc(8);
  head.writeUInt32LE(type, 0);
  head.writeUInt32LE(size, 4);
  const tail = Buffer.alloc(4);
  tail.writeUInt32LE(size, 0);
  return Buffer.concat([head, body, tail]);
};
const section = block(0x0a0d0d0a, Buffer.from('4d3c2b1a01000000ffffffffffffffff', 'hex'));
/** Описание адаптера; единица времени — 10^-7 с, как у pktmon. */
const adapter = (link) => block(1, Buffer.concat([Buffer.from([link, 0, 0, 0, 0, 0, 0, 0]), Buffer.from([9, 0, 1, 0, 7, 0, 0, 0, 0, 0, 0, 0])]));
const packet = (time, data) => {
  const head = Buffer.alloc(20);
  const ticks = BigInt(time) * 10000n;
  head.writeUInt32LE(Number(ticks >> 32n), 4);
  head.writeUInt32LE(Number(ticks & 0xffffffffn), 8);
  head.writeUInt32LE(data.length, 12);
  head.writeUInt32LE(data.length, 16);
  return block(6, Buffer.concat([head, data, Buffer.alloc((4 - (data.length % 4)) % 4)]));
};
const ip4 = (src, dst, protocol, port) => {
  const data = Buffer.alloc(24);
  data[0] = 0x45;
  data[9] = protocol;
  Buffer.from(src.split('.').map(Number)).copy(data, 12);
  Buffer.from(dst.split('.').map(Number)).copy(data, 16);
  data.writeUInt16BE(port, 22);
  return data;
};
const ip6 = (src, dst, protocol, port, type = 0) => {
  const data = Buffer.alloc(44);
  data[0] = 0x60;
  data[6] = protocol;
  for (const [text, at] of [[src, 8], [dst, 24]]) normalizeIp(text).split(':').forEach((group, i) => data.writeUInt16BE(parseInt(group, 16), at + i * 2));
  if (protocol === 58) data[40] = type;
  else data.writeUInt16BE(port, 42);
  return data;
};
/** Пакет TCP с флагами и `payload` байтами данных. */
const tcp = (src, from, dst, port, flags, payload = 0) => {
  const data = Buffer.concat([ip4(src, dst, 6, port), Buffer.alloc(16 + payload)]);
  data.writeUInt16BE(data.length, 2);
  data.writeUInt16BE(from, 20);
  data[32] = 0x50;
  data[33] = flags;
  return data;
};
const [FIN, SYN, RST, PSH, ACK] = [1, 2, 4, 8, 16];
const ethernet = (kind, data) => Buffer.concat([Buffer.alloc(12), Buffer.from(kind, 'hex'), data]);

describe('разбор записи трафика', () => {
  it('читает время, адреса и порты', () => {
    const file = Buffer.concat([
      section,
      adapter(1),
      packet(1797928155123, ethernet('0800', ip4('192.168.1.5', '203.0.113.7', 6, 443))),
      packet(1797928155200, ethernet('81000001' + '86dd', ip6('2001:db8::5', '2001:db8::9', 17, 53))),
      // ARP — не IP.
      packet(1797928155300, ethernet('0806', Buffer.alloc(28))),
    ]);
    const { packets, unknown } = parsePcapng(file);
    expect(unknown).toBe(0);
    expect(packets).toHaveLength(2);
    expect(packets[0]).toMatchObject({ src: '192.168.1.5', dst: '203.0.113.7', protocol: 'TCP', port: 443 });
    expect(Math.round(packets[0].time)).toBe(1797928155123);
    expect(packets[1]).toMatchObject({ src: '2001:db8:0:0:0:0:0:5', protocol: 'UDP', port: 53 });
  });

  it('понимает адаптеры без Ethernet и считает незнакомые', () => {
    const { packets, unknown } = parsePcapng(Buffer.concat([section, adapter(101), adapter(105), packet(1, ip4('10.0.0.2', '8.8.8.8', 17, 53)), (() => { const p = packet(2, Buffer.alloc(40)); p.writeUInt32LE(1, 8); return p; })()]));
    expect(packets).toHaveLength(1);
    expect(unknown).toBe(1);
  });

  it('отличает утечку от местного трафика', () => {
    const own = ['192.168.1.5', 'fe80::5%12', '2001:db8::5'];
    const p = (data) => parsePcapng(Buffer.concat([section, adapter(101), packet(1, data)])).packets[0];
    const leaks = [
      p(ip4('192.168.1.5', '203.0.113.7', 6, 443)),
      p(ip4('192.168.1.5', '192.168.1.1', 17, 53)),
      p(ip6('2001:db8::5', '2606:4700::1111', 6, 443)),
    ];
    const fine = [
      p(ip4('192.168.1.5', '192.168.1.1', 6, 80)),
      p(ip4('192.168.1.5', '239.255.255.250', 17, 1900)),
      p(ip4('192.168.1.5', '255.255.255.255', 17, 67)),
      p(ip4('203.0.113.7', '192.168.1.5', 6, 50000)),
      p(ip4('172.19.0.1', '203.0.113.7', 6, 443)),
      p(ip6('2001:db8::5', '2001:db8::1', 58, 0, 135)),
      p(ip6('fe80::5', 'ff02::fb', 17, 5353)),
    ];
    expect(outgoing([...fine, ...leaks], own)).toEqual(leaks);
    expect(summary(leaks)).toBe('TCP 443 × 2, UDP 53 × 1');
    expect(['172.15.0.1', '172.32.0.1', '100.64.0.1', '2a00:0:0:0:0:0:0:1'].some(isLocal)).toBe(false);
  });

  it('последние пакеты убитого ядра — не утечка, а всё остальное — утечка', () => {
    const [me, server] = ['192.168.1.5', '203.0.113.7'];
    // VPN работает с 1000, ядро убито в 2000.
    const { packets } = parsePcapng(Buffer.concat([section, adapter(101),
      packet(500, tcp(me, 50000, server, 443, SYN)),
      packet(1700, tcp(me, 50001, server, 443, SYN)),
      // Открыто до записи, а заговорило уже при VPN: чьё — неизвестно.
      packet(1750, tcp(server, 443, me, 50002, PSH | ACK, 10)),
      packet(1760, tcp(me, 50002, server, 443, ACK)),
      packet(2010, tcp(me, 50000, server, 443, RST | ACK)),
      packet(2011, tcp(me, 50001, server, 443, RST | ACK)),
      packet(2012, tcp(me, 50002, server, 443, FIN | ACK)),
      packet(2013, tcp(me, 50001, server, 443, PSH | ACK, 30)),
      packet(2014, tcp(me, 50001, server, 443, FIN | PSH | ACK, 30)),
      packet(2015, tcp(me, 50003, server, 443, SYN)),
      packet(2016, tcp(me, 50003, server, 443, RST)),
      packet(2017, tcp(me, 50001, '203.0.113.8', 443, RST)),
      packet(2018, tcp(me, 50001, server, 443, ACK)),
    ]));
    const found = outgoing(packets, [me]).filter((p) => p.time >= 2000);
    const last = lastWords(packets, found, 1000, 2000);
    expect(last.map((p) => Math.round(p.time))).toEqual([2011, 2018]);
    const leaked = found.filter((p) => !last.includes(p));
    expect(summary(leaked, (p) => p.kind)).toBe('TCP 443 отказ × 3, TCP 443 данные × 2, TCP 443 закрытие × 1, TCP 443 новое соединение × 1');
    expect(summary(leaked)).toBe('TCP 443 × 7');
    expect(leaked.map((p) => p.size)).toEqual([0, 0, 30, 30, 0, 0, 0]);
  });

  it('отказ Windows — только пустой ответ серверу, который только что написал', () => {
    const [me, server] = ['192.168.1.5', '203.0.113.7'];
    const { packets } = parsePcapng(Buffer.concat([section, adapter(101),
      packet(1000, tcp(server, 443, me, 50000, PSH | ACK, 10)),
      packet(1001, tcp(me, 50000, server, 443, RST)),
      // Сервер молчал или писал давно, другому порту; ответ с данными; закрытие вместо отказа.
      packet(1002, tcp(me, 50001, server, 443, RST)),
      packet(1003, tcp(me, 50000, server, 443, RST | ACK, 5)),
      packet(1004, tcp(me, 50000, server, 443, FIN | ACK)),
      packet(2500, tcp(me, 50000, server, 443, RST)),
    ]));
    expect(refusals(packets, outgoing(packets, [me])).map((p) => Math.round(p.time))).toEqual([1001]);
  });
});
