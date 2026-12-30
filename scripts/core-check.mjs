// Проверка нашей правки ядра (core/patches/xray-doh-stall.patch): соединение, через которое ядро ищет
// адреса сайтов, застыло — новые сайты должны открываться дальше.
//   node scripts/core-check.mjs [xray.exe]
//
// Всё внутри компьютера, интернет не нужен: DNS-сервер свой, между ним и ядром — реле, которое умеет
// «замораживать» соединения, то есть молчать, не закрывая их. Так выглядит пропавший сервер VPN.
import { spawn } from 'node:child_process';
import dgram from 'node:dgram';
import http2 from 'node:http2';
import net from 'node:net';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HOST = '127.0.0.1';
/** Дольше этого без ответа быть не должно. С официальным ядром 26.12.22 — 61 секунда. */
const LIMIT = 6000;
/** Сколько молчат и новые соединения: сервер пропал совсем. */
const OUTAGE = 4000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const listen = (server) => new Promise((r) => server.listen(0, HOST, () => r(server.address().port)));

/** Свой DNS поверх HTTP/2 без шифрования: на любой вопрос отвечает 192.0.2.1. */
function dnsServer() {
  const server = http2.createServer();
  server.on('stream', (stream) => {
    const parts = [];
    stream.on('error', () => {});
    stream.on('data', (d) => parts.push(d));
    stream.on('end', () => {
      const query = Buffer.concat(parts);
      let end = 12;
      while (query[end]) end += query[end] + 1;
      const question = query.subarray(12, end + 5);
      const head = Buffer.from([query[0], query[1], 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
      const answer = Buffer.from([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 1]);
      stream.respond({ ':status': 200, 'content-type': 'application/dns-message' });
      stream.end(Buffer.concat([head, question, answer]));
    });
  });
  return server;
}

async function freePort() {
  const server = net.createServer();
  const port = await listen(server);
  await new Promise((r) => server.close(r));
  return port;
}

export async function checkDns(xray) {
  const dns = dnsServer();
  const dnsPort = await listen(dns);
  const links = new Set();
  let silent = false;
  const relay = net.createServer((near) => {
    const far = net.connect(dnsPort, HOST);
    const link = { frozen: silent, near, far };
    links.add(link);
    near.on('data', (d) => link.frozen || far.write(d));
    far.on('data', (d) => link.frozen || near.write(d));
    for (const s of [near, far]) {
      s.on('error', () => {});
      s.on('close', () => { links.delete(link); near.destroy(); far.destroy(); });
    }
  });
  const relayPort = await listen(relay);
  const port = await freePort();
  const core = spawn(xray, ['run', '-c', 'stdin:'], { stdio: ['pipe', 'pipe', 'pipe'] });
  let output = '';
  for (const stream of [core.stdout, core.stderr]) stream.on('data', (d) => (output += d));
  core.stdin.end(JSON.stringify({
    log: { loglevel: 'warning', access: 'none' },
    dns: { tag: 'dns', queryStrategy: 'UseIPv4', disableCache: true, servers: [`h2c://${HOST}:${relayPort}/dns-query`] },
    inbounds: [{ tag: 'in', listen: HOST, port, protocol: 'dokodemo-door', settings: { address: '1.1.1.1', port: 53, network: 'udp' } }],
    // Первый выход никуда не ведёт: новое соединение обязано идти по правилу, как и прежнее.
    outbounds: [{ tag: 'none', protocol: 'blackhole' }, { tag: 'net', protocol: 'freedom' }, { tag: 'dns-out', protocol: 'dns' }],
    routing: { rules: [{ inboundTag: ['in'], outboundTag: 'dns-out' }, { inboundTag: ['dns'], outboundTag: 'net' }] },
  }));

  let count = 0;
  /** Один вопрос; false — за секунду не ответили. Как Windows: молчат — спросит ещё раз. */
  const ask = () => new Promise((resolve) => {
    const socket = dgram.createSocket('udp4');
    const labels = [`n${++count}`, 'example', 'com'].map((l) => Buffer.concat([Buffer.from([l.length]), Buffer.from(l)]));
    const done = (ok) => { clearTimeout(timer); socket.close(); resolve(ok); };
    const timer = setTimeout(() => done(false), 1000);
    socket.on('message', () => done(true));
    socket.on('error', () => done(false));
    socket.send(Buffer.concat([Buffer.from([count >> 8, count & 255, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0]), ...labels, Buffer.from([0, 0, 1, 0, 1])]), port, HOST);
  });
  /** Через сколько миллисекунд отвечают три вопроса подряд. */
  const alive = async (limit, name) => {
    const begun = Date.now();
    let since = begun;
    for (let row = 0; row < 3; ) {
      if (await ask()) row++;
      else {
        row = 0;
        since = Date.now();
        await sleep(50);
      }
      if (since - begun > limit) throw new Error(`${name}: адреса сайтов не находятся уже ${Math.round((since - begun) / 1000)} с\n${output.slice(-400)}`);
    }
    return since - begun;
  };

  try {
    await alive(8000, 'запуск');
    for (const link of links) link.frozen = true;
    const stall = await alive(LIMIT, 'соединение застыло');
    silent = true;
    for (const link of links) link.frozen = true;
    const back = sleep(OUTAGE).then(() => (silent = false));
    await Promise.all([back, (async () => { while (silent) await ask(); })()]);
    const outage = await alive(LIMIT, 'сервер вернулся');
    return { stall, outage };
  } finally {
    core.kill();
    relay.close();
    for (const link of links) { link.near.destroy(); link.far.destroy(); }
    dns.close();
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const xray = process.argv[2] ?? path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'core/bin/windows/xray.exe');
  try {
    const { stall, outage } = await checkDns(xray);
    console.log(`Поиск адресов: соединение застыло — ${stall / 1000} с, сервер пропадал — ${outage / 1000} с после возврата`);
    process.exit(0);
  } catch (error) {
    console.error('Ошибка: ' + error.message);
    process.exit(1);
  }
}
