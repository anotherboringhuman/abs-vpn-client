// Живая проверка VPN на Windows.
//
//   npm run test:live
//
// Перед запуском: другой VPN выключен, тестовая сборка установлена, в ней введён ключ,
// само приложение закрыто («Выход» в трее). Запускать в PowerShell «от имени администратора»:
// проверка убивает ядро и службу, а обычной программе, кроме самого приложения, служба не отвечает.
//
// Только Kill Switch и устойчивость (этап 7, около 4 минут): node scripts/live-test.mjs net
// В ней сетевой адаптер десять раз выключается и включается, а трафик записывает встроенный
// в Windows «Монитор пакетов». Запись разбирается на месте и сразу удаляется.
// Из неё только соединения, открытые до VPN (около минуты, адаптер не выключается):
// node scripts/live-test.mjs old
//
// То же и гибель ядра (15 раз подряд) и службы (6 раз) с Kill Switch, около пяти минут, адаптер
// не выключается. Ушёл чужой пакет — в отчёте будет имя программы, но не адрес:
// node scripts/live-test.mjs kill
//
// Только «Приложения»: какие программы идут через VPN, около 8 минут, адаптер не выключается:
// node scripts/live-test.mjs apps
// Только «Сайты» и свои локации, около 3 минут: node scripts/live-test.mjs sites
//
// Из «Приложений» только обрыв сервера, около 3 минут; один режим (only или except) — вдвое быстрее:
// node scripts/live-test.mjs outage only
//
// Только балансер: node scripts/live-test.mjs balancer
// Балансер на отдельной локации, по её имени в списке: node scripts/live-test.mjs balancer Test
//
// Только скорость: сколько занимает включение и выключение, поиск адресов сайтов и загрузка, около
// двух минут: node scripts/live-test.mjs speed. Отчёт — release/speed-report.txt
//
// Если что-то пошло не так и интернет пропал — в том же окне (или просто перезагрузить компьютер):
//   & "C:\Program Files\ABS VPN Test\abs-service.exe" stop
// Остался выключенным сетевой адаптер (перезагрузка его не включит): команду с его именем скрипт
// печатает в самом начале. То же самое: Параметры → Сеть → Дополнительные параметры → Включить.
//
// Скрипт говорит со службой так же, как приложение, и берёт серверы из сохранённой подписки.
// В отчёт (release/live-test-report.txt) не попадают ни ключи, ни адреса: только «да/нет»,
// время и протоколы. Интернет в конце возвращается в исходное состояние.
import { execFile, execFileSync, spawn, spawnSync } from 'node:child_process';
import dgram from 'node:dgram';
import dns from 'node:dns';
import fs from 'node:fs';
import https from 'node:https';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { lastWords, normalizeIp, openings, outgoing, refusals, startCapture, summary } from './lib-capture.mjs';
import { lonelyFallback, parseRemark } from './sub.mjs';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const release = process.env.ABS_RELEASE === '1';
const NAMES = release
  ? { service: 'AbsVpnService', display: 'ABS VPN', pipe: '\\\\.\\pipe\\abs-vpn', id: 'top.absvpn.client' }
  : { service: 'AbsVpnTestService', display: 'ABS VPN Test', pipe: '\\\\.\\pipe\\abs-vpn-test', id: 'top.absvpn.client.test' };
const RESCUE = `& "C:\\Program Files\\${NAMES.display}\\abs-service.exe" stop`;
/** Адаптер, который проверка сейчас выключила: на случай, если её прервут. */
let disabled = null;
/** Адреса серверов, до которых проверка закрыла дорогу: ядро не достаёт до них, как если бы сервер упал. */
let closed = [];
/** Наш адаптер: «ABS VPN» или «ABS VPN 2», если прежний застрял. */
const OURS = '^ABS VPN( \\d+)?$';
const isOurs = (name) => new RegExp(OURS).test(name);
const SERVICE_PROTOCOLS = new Set(['freedom', 'blackhole', 'dns', 'loopback']);
const PROTOCOLS = { vless: 'VLESS', hysteria: 'Hysteria 2', trojan: 'Trojan', shadowsocks: 'Shadowsocks', vmess: 'VMess' };

const lines = [];
const results = [];
function say(text = '') {
  console.log(text);
  lines.push(text);
}
function check(name, ok, note = '') {
  const mark = ok === null ? '—' : ok ? '✔' : '✖';
  results.push({ name, ok });
  say(`  ${mark} ${name}${note ? ` (${note})` : ''}`);
}
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function ps(command, env = {}) {
  return execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', command], {
    env: { ...process.env, ...env },
    maxBuffer: 64 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'ignore'],
  });
}

// ---------------------------------------------------------------- служба

/** Одна команда службе: строка JSON туда, строка JSON обратно. */
function ask(request) {
  return new Promise((resolve, reject) => {
    const socket = net.connect(NAMES.pipe);
    let answer = '';
    const timer = setTimeout(() => { socket.destroy(); reject(new Error('служба не ответила')); }, 10000);
    socket.on('connect', () => socket.write(JSON.stringify(request) + '\n'));
    socket.on('data', (chunk) => {
      answer += chunk;
      if (answer.includes('\n')) { clearTimeout(timer); socket.destroy(); resolve(JSON.parse(answer.split('\n')[0])); }
    });
    socket.on('error', (error) => { clearTimeout(timer); reject(error); });
  });
}

async function status() {
  const answer = await ask({ cmd: 'status' });
  return answer;
}

/** Ждёт состояния, для которого `done` вернёт true. */
async function waitFor(done, seconds) {
  const deadline = Date.now() + seconds * 1000;
  let last = null;
  while (Date.now() < deadline) {
    try { last = await status(); } catch { last = null; }
    if (last && done(last)) return last;
    await sleep(300);
  }
  return last;
}

async function connect(id, config, seconds = 45) {
  const started = Date.now();
  const answer = await ask({ cmd: 'connect', server: id, config });
  if (answer.type !== 'ok') return { ok: false, error: answer.code ?? 'отказ', ms: 0 };
  const final = await waitFor((s) => s.state === 'on' || (s.state === 'off' && s.error), seconds);
  remember();
  return { ok: final?.state === 'on', error: final?.error ?? (final?.state === 'on' ? null : 'не дождались'), ms: Date.now() - started, since: final?.since };
}

async function disconnect() {
  try { await ask({ cmd: 'disconnect' }); } catch { /* службы нет: отключать нечего */ }
  await waitFor((s) => s.state === 'off', 10);
  await sleep(1500);
}

// ---------------------------------------------------------------- сеть

function get(url, { family = 0, timeout = 8000 } = {}) {
  return new Promise((resolve) => {
    const request = https.get(url, { family, timeout, agent: false, headers: { 'User-Agent': 'curl/8' } }, (response) => {
      let body = '';
      response.on('data', (chunk) => { if (body.length < 4096) body += chunk; });
      response.on('end', () => resolve({ status: response.statusCode, body: body.trim() }));
    });
    request.on('timeout', () => request.destroy(new Error('timeout')));
    request.on('error', () => resolve(null));
  });
}

/**
 * Внешний адрес. Сам адрес в отчёт не попадает: его только сравнивают.
 *
 * Сайты выбраны так, чтобы маршрутизация подписки отправляла их через VPN. ipify.org,
 * ifconfig.me, 2ip.ru, ip.sb и checkip.amazonaws.com в геобазе RoscomVPN лежат в category-ru,
 * а её владелец в панели пускает напрямую: по ним IP с VPN не меняется, и это не утечка.
 */
async function externalIp() {
  for (const url of ['https://icanhazip.com', 'https://ipinfo.io/ip']) {
    const answer = await get(url, { family: 4 });
    if (answer?.status === 200 && /^\d+\.\d+\.\d+\.\d+$/.test(answer.body)) return answer.body;
  }
  return null;
}

const works = async () => (await get('https://www.gstatic.com/generate_204'))?.status === 204;

/**
 * Кто на самом деле спрашивает DNS за нас: сервер имён Akamai отвечает на whoami.akamai.net
 * адресом того DNS-сервера, который к нему пришёл. Без VPN это сервер провайдера или роутера,
 * с VPN — сервер из раздела dns подписки.
 *
 * Запрос типа A: на него отвечает раздел dns подписки.
 */
function resolverSeen() {
  // Через DNS-клиент Windows, как это делают обычные программы; кэш сначала сбрасываем.
  try {
    const out = ps("Clear-DnsClientCache; (Resolve-DnsName -Type A -DnsOnly -Name whoami.akamai.net -ErrorAction Stop | Where-Object { $_.IPAddress } | ForEach-Object { $_.IPAddress }) -join '|'").toString().trim();
    return out || null;
  } catch { return null; }
}

/**
 * Запросы, на которые раздел dns подписки не отвечает (TXT, SRV): ядро отправляет их дальше
 * через VPN. TXT o-o.myaddr.l.google.com возвращает адрес DNS-сервера, который спросил Google:
 * через VPN он не должен совпадать с тем, что без VPN. Сами адреса в отчёт не попадают.
 */
function otherRecords() {
  const run = (command) => { try { return ps(`Clear-DnsClientCache; ${command}`).toString().trim() || null; } catch { return null; } };
  return {
    txt: run("(Resolve-DnsName -Type TXT -DnsOnly -Name o-o.myaddr.l.google.com -ErrorAction Stop | Where-Object { $_.Strings } | ForEach-Object { $_.Strings }) -join '|'"),
    srv: run("@(Resolve-DnsName -Type SRV -DnsOnly -Name _xmpp-client._tcp.jabber.org -ErrorAction Stop | Where-Object { $_.Type -eq 'SRV' }).Count") !== null,
  };
}

/** Запрос DNS напрямую на адрес, мимо системного резолвера. true — ответ пришёл. */
const DNS_QUERY = Buffer.from([0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 7, ...Buffer.from('example'), 3, ...Buffer.from('com'), 0, 0, 1, 0, 1]);

/** Шлёт запросы DNS без остановки, 20 раз в секунду: так виден и самый миг, когда VPN оборвался. */
function spray(server) {
  const socket = dgram.createSocket('udp4');
  socket.on('error', () => { /* запрещено — это и нужно */ });
  const timer = setInterval(() => socket.send(DNS_QUERY, 53, server, () => {}), 50);
  return () => { clearInterval(timer); try { socket.close(); } catch { /* уже закрыт */ } };
}

function rawDns(server, timeout = 2500) {
  return new Promise((resolve) => {
    const socket = dgram.createSocket('udp4');
    const query = DNS_QUERY;
    const timer = setTimeout(() => { socket.close(); resolve(false); }, timeout);
    socket.on('message', () => { clearTimeout(timer); socket.close(); resolve(true); });
    socket.on('error', () => { clearTimeout(timer); try { socket.close(); } catch { /* уже закрыт */ } resolve(false); });
    socket.send(query, 53, server, (error) => { if (error) { clearTimeout(timer); socket.close(); resolve(false); } });
  });
}

/**
 * Есть ли выход в интернет по IPv6: соединение с адресом Cloudflare напрямую, без DNS.
 * По имени проверять нельзя: в туннеле DNS отдаёт только IPv4, и проверка прошла бы зря.
 */
function ipv6Works(timeout = 4000) {
  return new Promise((resolve) => {
    const socket = net.connect({ host: '2606:4700:4700::1111', port: 443, family: 6 });
    const done = (ok) => { socket.destroy(); resolve(ok); };
    socket.setTimeout(timeout, () => done(false));
    socket.on('connect', () => done(true));
    socket.on('error', () => done(false));
  });
}

/** DNS-серверы настоящей сети (обычно роутер): запрос к ним при включённом VPN — утечка. */
function localDnsServers() {
  return dns.getServers().filter((s) => /^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/.test(s));
}

function adapterExists() {
  return Object.keys(os.networkInterfaces()).some(isOurs);
}

// ---------------------------------------------------------------- подписка

function loadSubscription() {
  const file = path.join(process.env.APPDATA ?? '', NAMES.id, 'subscription.bin');
  if (!fs.existsSync(file)) throw new Error(`нет сохранённой подписки. Откройте «${NAMES.display}», введите ключ и закройте приложение через «Выход» в трее`);
  // Файл зашифрован DPAPI для текущего пользователя; расшифрованное живёт только в памяти.
  const plain = ps(
    "Add-Type -AssemblyName System.Security; $b=[IO.File]::ReadAllBytes($env:ABS_FILE); $e=[Text.Encoding]::ASCII.GetBytes('ABS VPN vault v1'); $p=[Security.Cryptography.ProtectedData]::Unprotect($b,$e,'CurrentUser'); $o=[Console]::OpenStandardOutput(); $o.Write($p,0,$p.Length)",
    { ABS_FILE: file },
  );
  const configs = JSON.parse(JSON.parse(plain.toString('utf8')).body.replace(/^\uFEFF/, ''));
  const proxies = (cfg) => (cfg.outbounds ?? []).filter((o) => !SERVICE_PROTOCOLS.has(o.protocol));
  const address = (o) => o.settings?.vnext?.[0]?.address ?? o.settings?.servers?.[0]?.address ?? o.settings?.address ?? '';
  const servers = configs.filter((cfg) => {
    const list = proxies(cfg);
    return parseRemark(cfg.remarks ?? '').type === 'server' && list.length > 0 && !list.every((o) => address(o) === '0.0.0.0');
  });
  const single = (protocol) => servers.find((cfg) => !cfg.routing?.balancers?.length && proxies(cfg).length === 1 && proxies(cfg)[0].protocol === protocol);
  // Локация по имени, как в списке приложения: без флага и значков, без учёта регистра.
  const byName = (name) => {
    const title = (cfg) => parseRemark(cfg.remarks ?? '').title.toLowerCase();
    const exact = servers.filter((cfg) => title(cfg) === name.toLowerCase());
    const near = servers.filter((cfg) => title(cfg).includes(name.toLowerCase()));
    return exact.length ? exact[0] : near.length === 1 ? near[0] : null;
  };
  /** Адреса серверов локации, уже разрешённые в IP. В отчёт не попадают. */
  const ips = async (cfg) => {
    const found = await Promise.all(proxies(cfg).map(address).filter(Boolean).map((host) => dns.promises.lookup(host.replace(/^\[|\]$/g, ''), { all: true }).catch(() => [])));
    return new Set(found.flat().map((a) => normalizeIp(a.address)));
  };
  return {
    byName,
    ips,
    singles: servers.filter((cfg) => !cfg.routing?.balancers?.length && proxies(cfg).length === 1),
    count: servers.length,
    balancer: servers.find((cfg) => cfg.routing?.balancers?.length && proxies(cfg).length > 1),
    vless: single('vless'),
    hysteria: single('hysteria'),
    proxies,
  };
}

// ---------------------------------------------------------------- проверки

async function question(text) {
  const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
  const answer = await new Promise((resolve) => rl.question(text, resolve));
  rl.close();
  return answer.trim();
}

function isAdmin() {
  return spawnSync('net.exe', ['session'], { stdio: 'ignore' }).status === 0;
}

/** Служба по данным Windows. Не через sc.exe: его ответ переведён на язык системы. */
function serviceInfo() {
  try {
    const out = ps(`Get-CimInstance Win32_Service -Filter "Name='${NAMES.service}'" | Select-Object State, ProcessId, PathName | ConvertTo-Json -Compress`).toString().trim();
    return out ? JSON.parse(out) : null;
  } catch { return null; }
}

function servicePid() {
  const info = serviceInfo();
  return info?.State === 'Running' && info.ProcessId ? info.ProcessId : null;
}

/** Наше ядро: процесс xray.exe, который запустила служба (её дочерний процесс). */
function xrayPid(parent) {
  try {
    const out = ps(`Get-CimInstance Win32_Process -Filter "Name='xray.exe' AND ParentProcessId=${parent}" | ForEach-Object { $_.ProcessId }`).toString().trim();
    return Number(out.split(/\s+/)[0]) || null;
  } catch { return null; }
}

async function testServer(title, id, config, base) {
  say(`\n${title}`);
  const result = await connect(id, config);
  check('подключение', result.ok, result.ok ? `${(result.ms / 1000).toFixed(1)} с` : `ошибка: ${result.error}`);
  if (!result.ok) { await disconnect(); return false; }

  const ip = await externalIp();
  check('внешний IP изменился', ip !== null && ip !== base.ip, ip === null ? 'адрес не узнали' : '');
  check('сайты открываются', await works());

  const seen = resolverSeen();
  check('DNS идёт не через провайдера', seen !== null && seen !== base.resolver, seen === null ? 'имя не разрешилось' : base.resolver === null ? 'без VPN сервер DNS узнать не удалось' : '');
  const other = otherRecords();
  check('TXT отвечает и идёт через VPN', other.txt !== null && other.txt !== base.other.txt, other.txt === null ? 'нет ответа' : base.other.txt === null ? 'без VPN TXT не ответил' : '');
  check('SRV отвечает', other.srv);
  for (const server of base.localDns) check('запрос DNS на роутер мимо туннеля заблокирован', !(await rawDns(server)));
  check('запрос DNS на 8.8.8.8 проходит (через туннель)', await rawDns('8.8.8.8'));

  check('IPv6 не проходит', !(await ipv6Works()), base.ipv6 ? '' : 'в вашей сети IPv6 нет: проверка формальная');

  await disconnect();
  let back = null;
  for (let i = 0; i < 10 && back !== base.ip; i++) { back = await externalIp(); if (back !== base.ip) await sleep(1000); }
  check('после отключения внешний IP вернулся', back === base.ip);
  check('адаптер ABS VPN исчез', !adapterExists());
  return true;
}

/** Какой сервер балансер выбирает первым: группа с наименьшим весом (costs). Без адресов и меток серверов. */
function balancerHint(config) {
  const strategy = config.routing?.balancers?.[0]?.strategy ?? {};
  const costs = [...(strategy.settings?.costs ?? [])].sort((a, b) => (a.value ?? 0) - (b.value ?? 0));
  if (costs.length) return `основной сервер (группа «${costs[0].match}», у неё наименьший вес)`;
  if (strategy.type === 'leastLoad' || strategy.type === 'leastPing') return 'сервер с самым быстрым ответом (балансер выбирает по скорости)';
  return 'сервер, через который сейчас идёт подключение';
}

async function testBalancer(config, base, name = 'Лучшая локация') {
  say(`\nБалансер «${name}»: что будет, если текущий сервер остановится`);
  const result = await connect(name === 'Лучшая локация' ? 'best' : 'test', config);
  check('подключение', result.ok, result.ok ? '' : `ошибка: ${result.error}`);
  if (!result.ok) { await disconnect(); return; }
  // Адрес запоминаем до остановки сервера: после неё первые секунды запросы не проходят.
  const before = await externalIp();
  say(`  Теперь в панели выключите у «${name}» ${balancerHint(config)}.`);
  say('  Если внешний IP не сменится, значит, выключен не тот сервер: проверка это покажет.');
  const answer = await question('  Выключили — нажмите Enter. Чтобы пропустить проверку, введите «нет» и Enter: ');
  if (answer) { check('переключение на другой сервер', null, 'пропущено'); await disconnect(); return; }
  const started = Date.now();
  let lastFail = null, firstOkAfterFail = null, fails = 0, total = 0;
  while (Date.now() - started < 120000) {
    const ok = (await works()) && resolverSeen() !== null;
    total++;
    if (!ok) { fails++; lastFail = Date.now(); firstOkAfterFail = null; } else if (lastFail && !firstOkAfterFail) firstOkAfterFail = Date.now();
    process.stdout.write(ok ? '.' : 'x');
    await sleep(3000);
  }
  process.stdout.write('\n');
  const alive = (await works()) && (await status()).state === 'on';
  check('сайты и DNS работают после остановки сервера', alive, fails ? `перерыв около ${Math.round(((firstOkAfterFail ?? Date.now()) - (lastFail - 3000 * fails)) / 1000)} с, неудачных проверок ${fails} из ${total}` : 'без перерыва');
  const ip = await externalIp();
  check('внешний IP по-прежнему не ваш', ip !== null && ip !== base.ip);
  check('VPN перешёл на другой сервер (внешний IP сменился)', ip !== null && before !== null && ip !== before,
    before === null ? 'адрес до остановки узнать не удалось' : ip === before ? 'адрес тот же: выключен не тот сервер, или оба выходят в интернет с одного адреса' : '');
  say('  Не забудьте включить сервер в панели обратно.');
  await disconnect();
}

async function testRecovery(config, base) {
  say('\nВосстановление после сбоев');
  let result = await connect('best', config);
  check('подключение', result.ok, result.ok ? '' : `ошибка: ${result.error}`);
  if (!result.ok) { await disconnect(); return; }

  // 1. Убиваем ядро: служба должна поднять его сама.
  const service = servicePid();
  const xray = service ? xrayPid(service) : null;
  if (!xray) check('ядро найдено', false);
  else {
    spawnSync('taskkill.exe', ['/F', '/PID', String(xray)], { stdio: 'ignore' });
    const started = Date.now();
    await sleep(700);
    const again = await waitFor((s) => s.state === 'on' || (s.state === 'off' && s.error), 60);
    check('убитое ядро: служба переподключилась сама', again?.state === 'on', `${((Date.now() - started) / 1000).toFixed(1)} с`);
    check('таймер сессии не сбросился', again?.since === result.since);
    check('сайты открываются', await works());
    const ip = await externalIp();
    check('внешний IP не ваш', ip !== null && ip !== base.ip);
  }

  // 2. Убиваем службу: ядро обязано умереть вместе с ней, интернет — остаться рабочим.
  const pid = servicePid();
  if (!pid) { check('служба найдена', false); return; }
  spawnSync('taskkill.exe', ['/F', '/PID', String(pid)], { stdio: 'ignore' });
  await sleep(2500);
  check('убитая служба: ядро завершилось вместе с ней', xrayPid(pid) === null);
  check('адаптер ABS VPN исчез', !adapterExists());
  check('интернет работает', await works());
  const direct = await externalIp();
  check('внешний IP снова ваш (Kill Switch выключен)', direct === base.ip);
  let restarted = null;
  for (let i = 0; i < 30 && !restarted; i++) { restarted = servicePid(); if (!restarted) await sleep(1000); }
  check('Windows запустила службу заново', restarted !== null && restarted !== pid);
  const idle = await waitFor((s) => s.state === 'off', 15);
  check('после перезапуска служба выключена и отвечает', idle?.state === 'off');
  result = await connect('best', config);
  check('подключение после сбоя работает', result.ok, result.ok ? '' : `ошибка: ${result.error}`);
  await disconnect();
}

// ---------------------------------------------------------------- Kill Switch и смена сети

/** Все адреса компьютера, кроме адреса туннеля. */
function ownAddresses() {
  return Object.entries(os.networkInterfaces()).filter(([name]) => !isOurs(name)).flatMap(([, list]) => list ?? []).filter((a) => !a.internal).map((a) => a.address);
}

/** Настоящий адаптер, через который идёт интернет без VPN, и адрес роутера. */
function realAdapter() {
  const out = ps(`[Console]::OutputEncoding = [Text.Encoding]::UTF8; $r = Get-NetRoute -DestinationPrefix '0.0.0.0/0' | Where-Object { $_.InterfaceAlias -notmatch '${OURS}' } | Sort-Object { $_.RouteMetric + (Get-NetIPInterface -InterfaceIndex $_.ifIndex -AddressFamily IPv4).InterfaceMetric } | Select-Object -First 1; $a = Get-NetAdapter -InterfaceIndex $r.ifIndex; @{ guid = $a.InterfaceGuid; name = $a.Name; gateway = $r.NextHop } | ConvertTo-Json -Compress`);
  return JSON.parse(out.toString('utf8').replace(/^\uFEFF/, ''));
}

function switchAdapter(guid, on) {
  if (!on) disabled = guid;
  ps(`Get-NetAdapter | Where-Object InterfaceGuid -eq '${guid}' | ${on ? 'Enable' : 'Disable'}-NetAdapter -Confirm:$false`);
  if (on) disabled = null;
}

/** Сколько правил Kill Switch стоит в Windows. */
function filterCount() {
  const file = path.join(os.tmpdir(), `abs-filters-${process.pid}.xml`);
  try {
    spawnSync('netsh.exe', ['wfp', 'show', 'filters', `file=${file}`], { stdio: 'ignore', windowsHide: true });
    return fs.readFileSync(file, 'utf8').split(`${NAMES.display}: `).length - 1;
  } finally { fs.rmSync(file, { force: true }); }
}

function xrayPids() {
  const { stdout } = spawnSync('tasklist.exe', ['/FI', 'IMAGENAME eq xray.exe', '/FO', 'CSV', '/NH'], { windowsHide: true });
  return [...stdout.toString('latin1').matchAll(/"xray\.exe","(\d+)"/gi)].map((m) => Number(m[1]));
}

/** Номера ядер, которые работали за эту проверку: по ним узнаём хвосты прежних (`ownersOf`). */
const cores = new Set();
function remember() {
  for (const pid of xrayPids()) cores.add(pid);
}

/** Кто открыл какое соединение: `{ protocol, address, port, pid }`. */
function connections() {
  return parseConnections(spawnSync('netstat.exe', ['-ano'], { windowsHide: true, maxBuffer: 64 * 1024 * 1024 }).stdout.toString('latin1'));
}
/** То же, не останавливая остальную проверку. */
function connectionsSoon() {
  return new Promise((resolve) => {
    execFile('netstat.exe', ['-ano'], { windowsHide: true, encoding: 'latin1', maxBuffer: 64 * 1024 * 1024 }, (_, stdout) => resolve(parseConnections(stdout ?? '')));
  });
}
function parseConnections(text) {
  const rows = text.split(/\r?\n/).map((line) => line.trim().split(/\s+/));
  return rows.filter((c) => /^(TCP|UDP)/.test(c[0])).map((c) => {
    const at = c[1].lastIndexOf(':');
    return { protocol: c[0].slice(0, 3), address: c[1].slice(0, at), port: c[1].slice(at + 1), pid: Number(c.at(-1)) };
  });
}

/** Порты, с которых работает процесс: «TCP 50123». */
function portsOf(pid, list = connections()) {
  return new Set(list.filter((c) => c.pid === pid).map((c) => `${c.protocol} ${c.port}`));
}

function opens(host, port, timeout) {
  return new Promise((resolve) => {
    const socket = net.connect({ host, port });
    const done = (ok) => { socket.destroy(); resolve(ok); };
    socket.setTimeout(timeout, () => done(false));
    socket.on('connect', () => done(true));
    socket.on('error', () => done(false));
  });
}

/** Ответил ли адрес на ping. Имя спрашивает через DNS самой Windows. */
function pings(host, timeout) {
  return new Promise((resolve) => {
    const child = spawn('ping.exe', ['-n', '1', '-w', String(timeout), host], { stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true });
    let out = '';
    const timer = setTimeout(() => child.kill(), timeout + 500);
    child.stdout.on('data', (chunk) => { out += chunk.toString('latin1'); });
    child.on('close', () => { clearTimeout(timer); resolve(/TTL=/i.test(out)); });
    child.on('error', () => resolve(false));
  });
}

/**
 * Соединение, открытое ещё до VPN: мимо VPN уже нельзя, а программа всё пишет в него.
 * `silent` — молчит, пока не позовут `talk`: такое не оборвётся само, пока VPN включается.
 * Сервер ждёт конца начатой записи TLS и держит соединение 15–20 секунд: этого хватает.
 */
function oldConnection(host, silent) {
  const socket = net.connect({ host, port: 443, noDelay: true });
  let port = null;
  let ended = null;
  let timer = null;
  const talk = () => { timer ??= setInterval(() => { if (socket.writable) socket.write(Buffer.from([1])); }, 100); };
  socket.on('error', () => { ended ??= 'оборвано'; });
  socket.on('end', () => { ended ??= 'закрыл сервер'; });
  socket.on('connect', () => {
    port = socket.localPort;
    socket.write(Buffer.from([0x16, 3, 1, 0x40, 0]));
    if (!silent) talk();
  });
  socket.resume();
  return { talk, port: () => port, ended: () => ended, stop() { clearInterval(timer); socket.destroy(); } };
}

/** Все способы выйти в интернет сразу. Возвращает те, что сработали. */
async function tryEverything(base, timeout = 1500) {
  const ways = {
    'сайт по адресу': opens('1.1.1.1', 443, timeout),
    'сайт IPv6': ipv6Works(timeout),
    'DNS 8.8.8.8': rawDns('8.8.8.8', timeout),
    'DNS роутера': Promise.all(base.localDns.map((server) => rawDns(server, timeout))).then((list) => list.includes(true)),
    ping: pings('1.1.1.1', timeout),
    // Каждый раз новое имя (все они ведут на 1.1.1.1): иначе Windows ответит из памяти.
    'имя через Windows': pings(`t${Date.now().toString(36)}.1.1.1.1.sslip.io`, timeout),
  };
  const names = Object.keys(ways);
  const passed = await Promise.all(Object.values(ways));
  return names.filter((_, i) => passed[i]);
}

/** Утечки за время `[from, to]`, кроме соединений с портов `ports`: это порты убитого ядра. */
function leaks(packets, own, ports, from, to) {
  return outgoing(packets, own).filter((p) => p.time >= from && p.time <= to && !ports.has(`${p.protocol} ${p.from}`));
}

/**
 * Метка в записи: ping роутера. Локальная сеть открыта всегда, поэтому пакет обязан быть
 * в записи и в то же время по часам компьютера. Нет метки — «утечек нет» ничего не значит.
 */
async function beacon(gateway) {
  const at = Date.now();
  await pings(gateway, 700);
  return { at, until: Date.now() };
}
function beaconSeen(packets, own, gateway, mark) {
  const mine = new Set(own.map(normalizeIp));
  return packets.some((p) => p.protocol === 'ICMP' && p.dst === gateway && mine.has(p.src) && p.time >= mark.at - 250 && p.time <= mark.until + 250);
}

/** Три метки подряд: одиночный ping может потеряться и сам, а в записи нужна хотя бы одна. */
async function beacons(gateway) {
  const marks = [await beacon(gateway)];
  while (marks.length < 3) { await sleep(300); marks.push(await beacon(gateway)); }
  return marks;
}
/** Шла ли запись с начала до конца: метки видны и там, и там. */
function recordedAll(packets, own, gateway, first, last) {
  const [start, end] = [first, last].map((marks) => marks.some((mark) => beaconSeen(packets, own, gateway, mark)));
  if (start && end) return { ok: true, text: '' };
  const where = start ? 'в конце' : end ? 'в начале' : 'ни в начале, ни в конце';
  return { ok: false, text: `меток не видно ${where}, пакетов в записи: ${packets.length}` };
}

/** Пробные запросы `tryEverything`, которые ушли с настоящего адаптера. Ядро и служба таких не шлют. */
function marked(packets, own, base, from, to) {
  const asked = new Set(['8.8.8.8', ...base.localDns.map(normalizeIp)]);
  return outgoing(packets, own).filter((p) => p.time >= from && p.time <= to && ((p.protocol === 'ICMP' && p.dst === '1.1.1.1') || (p.protocol === 'UDP' && p.port === 53 && asked.has(p.dst))));
}

async function killSwitch(on) {
  const answer = await ask({ cmd: 'set_kill_switch', on });
  if (answer.type !== 'ok') throw new Error('служба не знает команды Kill Switch. Установите свежую тестовую сборку из release/');
}

/** Имена запущенных программ по номеру процесса. */
function programs() {
  const { stdout } = spawnSync('tasklist.exe', ['/FO', 'CSV', '/NH'], { windowsHide: true, maxBuffer: 16 * 1024 * 1024 });
  return new Map([...stdout.toString('latin1').matchAll(/^"([^"]+)","(\d+)"/gm)].map((m) => [Number(m[2]), m[1]]));
}

const OTHER = 'другая программа';
const FORMER = 'прежнее ядро';
const GONE = `${OTHER}, её уже нет`;
/**
 * Чьё соединение с настоящего адреса. Сверяем и адрес: тот же порт внутри VPN — другое. Имя чужой
 * программы нужно, только если её пакет ушёл мимо VPN: тогда оно попадёт в отчёт.
 *
 * Соединение, которое программа закрыла сама, Windows доводит до конца и после её гибели: досылает
 * последние данные и отвечает серверу. Процесса уже нет, но номер у соединения прежний (проверено
 * опытом 30.12.2026). Хвосты прежних ядер — не утечка: ядру выход в сеть разрешён, и идёт через него
 * только то, что уже зашифровано для сервера VPN или по правилам подписки идёт напрямую.
 */
function ownersOf(known, list, xray, service) {
  const name = (pid) => {
    if (pid === xray) return 'ядро';
    if (pid === service) return 'служба';
    // Номер 0 — у соединений, которые уже закрыты.
    if (pid === 0) return 'уже закрыто';
    if (!known.has(pid)) return cores.has(pid) ? FORMER : GONE;
    return `${OTHER} ${known.get(pid)}`;
  };
  return new Map(list.filter((c) => c.protocol === 'TCP').map((c) => [`${c.address} ${c.port}`, name(c.pid)]));
}

/**
 * Приложение закрыли прямо перед проверкой, и Windows ещё досылает последнее за его ядро. Ядру это
 * можно, но номера его процесса мы не знаем и приняли бы за утечку. Чужие закрытые программы проверяет
 * `testTails`.
 */
async function settle() {
  const left = () => {
    const list = connections().filter((c) => c.protocol === 'TCP' && c.pid && !/^(127\.|\[::1\])/.test(c.address));
    const known = programs();
    return list.filter((c) => !known.has(c.pid)).length;
  };
  const deadline = Date.now() + 60000;
  let count = left();
  if (count) say('  ждём, пока Windows закроет соединения уже закрытых программ (до минуты)');
  while (count && Date.now() < deadline) { await sleep(1000); count = left(); }
  if (count) say(`  осталось таких соединений: ${count}`);
}

/** Дополняет `owners` соединениями, которых не было в первом списке. */
function addOwners(owners, more) {
  for (const [key, who] of more) if (!owners.has(key)) owners.set(key, who);
}

/**
 * Убивает службу и ждёт, пока Windows запустит её снова: ядра в это время нет, держится только
 * блокировка. Всё это время пробует выйти в интернет. `idle` — что служба ответила, вернувшись.
 */
async function killService(base, service) {
  const xray = xrayPid(service);
  const begun = Date.now();
  await sleep(300);
  const known = programs();
  const list = connections();
  const ports = xray ? portsOf(xray, list) : new Set();
  const owners = ownersOf(known, list, xray, service);
  const alive = Date.now();
  spawnSync('taskkill.exe', ['/F', '/PID', String(service)], { stdio: 'ignore' });
  const deadline = Date.now() + 5000;
  while (xray && xrayPids().includes(xray) && Date.now() < deadline) await sleep(30);
  const died = !xray || !xrayPids().includes(xray);
  const from = Date.now();
  const after = connectionsSoon();
  const passed = [];
  let idle = null;
  for (let round = 0; round < 12 && (round < 3 || !idle); round++) {
    passed.push(...await tryEverything(base));
    try { idle = await status(); } catch { idle = null; }
  }
  const to = Date.now();
  // Кто открыл соединение уже после списка: например, сама вернувшаяся служба.
  addOwners(owners, ownersOf(known, await after, xray, service));
  addOwners(owners, ownersOf(programs(), connections(), xray, null));
  return { begun, died, idle, passed, window: { name: 'служба убита', ports, owners, alive, from, to } };
}

/**
 * Убивает ядро и ждёт, пока служба запустит новое. Всё это время пробует выйти в интернет.
 * `alive` — ядро ещё точно работало, `from`–`to` — его точно не было.
 */
async function killCore(base, xray, service) {
  const before = new Set(xrayPids());
  const begun = Date.now();
  await sleep(300);
  const known = programs();
  // Прямо перед гибелью: чем позже список, тем меньше соединений ядро успеет открыть после него.
  const list = connections();
  const ports = portsOf(xray, list);
  const owners = ownersOf(known, list, xray, service);
  const alive = Date.now();
  spawnSync('taskkill.exe', ['/F', '/PID', String(xray)], { stdio: 'ignore' });
  const from = Date.now();
  // Соединения, которые успели открыться между списком и гибелью: ядра уже нет, а чужие видны.
  const after = connectionsSoon();
  const tries = tryEverything(base, 900);
  let to = from;
  while (Date.now() - from < 20000) {
    const now = Date.now();
    if (xrayPids().some((pid) => !before.has(pid))) break;
    to = now;
    await sleep(30);
  }
  remember();
  addOwners(owners, ownersOf(known, await after, xray, service));
  return { begun, window: { name: 'ядро убито', ports, owners, alive, from, to }, passed: await tries };
}

/**
 * Что ушло наружу за время `w`. `quiet` — что утечкой не считается: последние пакеты соединений ядра,
 * открытых уже после списка портов (`lastWords`) и оставшихся от прежних ядер (`ownersOf`), и пустые
 * отказы самой Windows (`refusals`). VPN с Kill Switch работал с `ready`.
 */
function escaped(packets, own, w, ready) {
  const opened = openings(packets);
  const owner = (p) => w.owners?.get(`${p.src} ${p.from}`) ?? 'хозяин неизвестен';
  const ours = (p) => ['ядро', FORMER].includes(owner(p));
  const seen = leaks(packets, own, w.ports, w.from, w.to);
  const all = seen.filter((p) => !ours(p));
  const last = lastWords(packets, all, ready, w.from).filter((p) => !owner(p).startsWith(OTHER));
  // Пока VPN работал, мимо него могли говорить только ядро и служба.
  const others = outgoing(packets, own).filter((p) => ['новое соединение', 'данные'].includes(p.kind) && p.time >= ready && p.time < w.from && owner(p).startsWith(OTHER));
  // Пустой отказ шлёт сама Windows: в ответ серверу или за программу, которой уже нет. За работающую
  // программу не засчитываем: ей мимо VPN нельзя и это.
  const answered = refusals(packets, all);
  const refused = all.filter((p) => !last.includes(p) && p.kind === 'отказ' && (owner(p) === GONE || (answered.includes(p) && !owner(p).startsWith(OTHER))));
  const found = [...others, ...all.filter((p) => !last.includes(p) && !refused.includes(p))];
  const when = (p) => (opened(p) === null ? 'открыто до записи' : opened(p) < ready ? 'открыто до VPN' : opened(p) < w.alive ? 'открыто при VPN' : opened(p) < w.from ? 'открыто в миг обрыва' : 'открыто после обрыва');
  const more = (p) => (p.kind ? `${p.kind} (${when(p)}, ${owner(p)})` : '');
  const closed = last.length + seen.length - all.length;
  const quiet = [closed ? `последних пакетов ядра: ${closed}` : '', refused.length ? `пустых отказов Windows: ${refused.length}` : ''].filter(Boolean).join('; ');
  if (!found.length) return { found, quiet, note: '' };
  // Одна это программа или много соединений сразу и отвечает ли им кто-то: без ответов это не связь.
  const flows = new Set(found.map((p) => `${p.src} ${p.from} ${p.dst} ${p.port}`));
  const answers = packets.filter((p) => p.time >= found[0].time && p.time <= w.to && flows.has(`${p.dst} ${p.port} ${p.src} ${p.from}`)).length;
  const note = `ушло: ${summary(found, more)}; первый через ${Math.round(found[0].time - w.from)} мс; соединений: ${flows.size}, байт данных: ${found.reduce((sum, p) => sum + (p.size ?? 0), 0)}, ответных пакетов: ${answers}`;
  return { found, quiet, note };
}

/** Гибель ядра и службы много раз подряд: утечка, которая случается не всегда, за один раз могла бы и не попасться. */
async function testKills(config, base, adapter, rounds = 15, services = 6) {
  say(`\nKill Switch: ядро убито ${rounds} раз подряд, служба — ${services}`);
  const own = ownAddresses();
  await killSwitch(true);
  const capture = startCapture();
  const started = Date.now();
  const [marks, runs, passed] = [[await beacon(adapter.gateway)], [], new Set()];
  const names = new Set();
  const quiet = spray('8.8.8.8');
  try {
    for (let i = 1; i <= rounds + services; i++) {
      const service = servicePid();
      const result = await connect('best', config);
      if (!result.ok) {
        if (result.error === 'other_vpn') throw new Error('включён другой VPN. Выключите его (полностью выйти из него) и запустите проверку снова');
        say(`    ${i} из ${rounds + services}: не подключились (${result.error}), пропущено`);
        continue;
      }
      const ready = Date.now();
      const name = Object.keys(os.networkInterfaces()).find(isOurs);
      if (name) names.add(name);
      // Каждый раз в другую секунду после включения: ядро в это время занято разным.
      await sleep(500 + (i % 5) * 500);
      const xray = xrayPid(service);
      if (xray) {
        const { window, passed: ways } = await (i > rounds ? killService(base, service) : killCore(base, xray, service));
        runs.push({ ...window, ready });
        ways.forEach((way) => passed.add(way));
      } else say(`    ${i} из ${rounds + services}: ядро не нашли, пропущено`);
      await disconnect();
      // Вторая половина — с другим именем адаптера, как если бы прежний застрял.
      if (i === Math.floor(rounds / 2)) await ask({ cmd: 'rename_adapter' });
    }
    marks.push(await beacon(adapter.gateway));
  } finally {
    quiet();
    const { packets } = capture.stop();
    const recorded = marks.length === 2 && marks.every((m) => beaconSeen(packets, own, adapter.gateway, m)) && outgoing(packets, own).some((p) => p.time > started);
    check('запись шла всё время проверки', recorded, recorded ? '' : 'строкам об утечках ниже верить нельзя');
    const results = runs.map((w) => escaped(packets, own, w, w.ready));
    results.forEach((r, i) => { if (r.found.length || r.quiet) say(`    раз ${i + 1}, ${runs[i].name}: ${[r.note, r.quiet].filter(Boolean).join('; ')}`); });
    const bad = results.filter((r) => r.found.length).length;
    const seconds = runs.reduce((sum, w) => sum + w.to - w.from, 0) / 1000;
    check('наружу не ушло ни одного пакета', recorded && runs.length >= (rounds + services) / 2 && bad === 0 && runs.every((w) => w.to > w.from), `утечек: ${bad} из ${runs.length}; без ядра всего ${seconds.toFixed(1)} с`);
    check('ни один способ выйти в интернет не сработал', passed.size === 0, [...passed].join(', '));
    check('служба умеет брать другой адаптер', names.size > 1, [...names].join(', '));
    await disconnect();
    await killSwitch(false);
  }
}

async function testKillSwitch(config, base, adapter) {
  say('\nKill Switch: убитое ядро и убитая служба');
  const own = ownAddresses();

  // Сначала убеждаемся, что запись трафика вообще видит то, что уходит в интернет.
  // Считаем той же функцией и по тем же часам, что и утечки ниже.
  let capture = startCapture();
  let started = Date.now();
  const mark = await beacon(adapter.gateway);
  const open = await tryEverything(base);
  const control = capture.stop();
  const seen = leaks(control.packets, own, new Set(), started, Date.now());
  const clear = beaconSeen(control.packets, own, adapter.gateway, mark) && seen.length > 0 && marked(control.packets, own, base, started, Date.now()).length > 0;
  check('без VPN запись видит трафик', clear && open.length > 0, clear ? `проходит: ${open.join(', ')}` : `запись не видит пакетов, незнакомых ${control.unknown}`);
  if (!clear) return;
  if (!base.ipv6) say('  — IPv6 в вашей сети нет: по IPv6 проверка формальная');
  const gateway = await pings(adapter.gateway, 1000);

  await killSwitch(true);
  capture = startCapture();
  started = Date.now();
  const windows = [];
  const marks = [];
  const moments = [];
  let passed = [];
  const quiet = spray('8.8.8.8');
  await sleep(1000);
  let ready = Infinity;
  try {
    const result = await connect('best', config);
    ready = Date.now();
    check('подключение с Kill Switch', result.ok, result.ok ? `${(result.ms / 1000).toFixed(1)} с` : `ошибка: ${result.error}`);
    if (!result.ok) return;
    check('правила Kill Switch стоят', filterCount() > 0);
    check('сайты открываются', await works());

    // 1. Убито ядро: пока служба не запустила новое, наружу не должно уйти ничего.
    const service = servicePid();
    const xray = xrayPid(service);
    marks.push(await beacon(adapter.gateway));
    const killed = await killCore(base, xray, service);
    windows.push(killed.window);
    passed.push(...killed.passed);
    const { from } = killed.window;
    // Пока новое ядро поднимается, оно и служба уже говорят с сетью, поэтому «ни одного пакета»
    // здесь не проверить. Проверяем другое: пробные запросы мимо VPN не уходят.
    let again = null;
    while (again?.state !== 'on' && Date.now() - from < 60000) {
      await tryEverything(base, 700);
      again = await waitFor((s) => s.state === 'on', 0.1);
    }
    moments.push({ name: 'ядро убито и VPN восстанавливался', from: killed.begun, to: Date.now() });
    check('служба подняла VPN сама', again?.state === 'on', `${((Date.now() - from) / 1000).toFixed(1)} с`);
    check('сайты открываются', await works());

    // 2. Убита служба: ядра нет, поднимать VPN некому, держится только блокировка.
    const { begun, died, idle, passed: ways, window } = await killService(base, service);
    check('ядро завершилось вместе со службой', died);
    passed.push(...ways);
    windows.push(window);
    moments.push({ name: 'служба убита', from: begun, to: window.to });
    marks.push(await beacon(adapter.gateway));
    check('служба вернулась и сообщает о блокировке', idle?.state === 'off' && idle?.blocked === true);
    if (gateway) check('локальная сеть работает и при блокировке', await pings(adapter.gateway, 1500));
  } finally {
    quiet();
    const { packets } = capture.stop();
    // Метки до и после: запись шла всё это время, и часы у неё те же.
    const recorded = marks.length === 2 && marks.every((m) => beaconSeen(packets, own, adapter.gateway, m)) && outgoing(packets, own).some((p) => p.time > started);
    if (windows.length) check('запись шла всё время проверки', recorded, recorded ? '' : 'строкам об утечках ниже верить нельзя');
    for (const w of windows) {
      const { found, quiet: calm, note } = escaped(packets, own, w, ready);
      const time = `за ${((w.to - w.from) / 1000).toFixed(1)} с${calm ? `; ${calm}` : ''}`;
      check(`${w.name}: наружу не ушло ни одного пакета`, recorded && found.length === 0 && w.to > w.from, note ? `${note}; ${time}` : time);
    }
    // Окна выше начинаются, когда процесс уже убит. Здесь — и сам миг падения.
    for (const m of moments) {
      const found = marked(packets, own, base, m.from, m.to);
      const late = found.length ? `ушло: ${summary(found)}; первый через ${Math.round(found[0].time - m.from - 300)} мс после падения` : '';
      check(`${m.name}: пробные запросы мимо VPN не ушли`, recorded && found.length === 0, late);
    }
    passed = [...new Set(passed)];
    if (windows.length) check('ни один способ выйти в интернет не сработал', passed.length === 0, passed.join(', '));
    await disconnect();
  }
  check('«Отключить» снимает блокировку', filterCount() === 0 && (await status()).blocked === false);
  check('интернет работает', await works());
}

/** Соединения, открытые до VPN: Kill Switch обязан закрыть и их, а не только новые. */
async function testOldConnections(config, adapter) {
  say('\nСоединения, открытые до VPN');
  const own = ownAddresses();
  await killSwitch(true);
  const host = (await opens('9.9.9.9', 443, 1500)) ? '9.9.9.9' : '1.1.1.1';
  const capture = startCapture();
  const old = [['которое всё время пишет', oldConnection(host, false)], ['которое молчало до блокировки', oldConnection(host, true)]];
  await sleep(500);
  let from = null;
  let mark = null;
  try {
    const result = await connect('best', config);
    check('подключение с Kill Switch', result.ok, result.ok ? '' : `ошибка: ${result.error}`);
    if (!result.ok) return;
    from = { at: Date.now(), ended: old.map(([, one]) => one.ended()) };
    for (const [, one] of old) one.talk();
    await sleep(5000);
    // Дальше мы закрываем соединения сами: прощальный пакет Windows утечкой не считаем.
    from.until = Date.now();
    mark = await beacon(adapter.gateway);
  } finally {
    for (const [, one] of old) one.stop();
    const { packets } = capture.stop();
    if (from) {
      const recorded = mark !== null && beaconSeen(packets, own, adapter.gateway, mark);
      check('запись шла всё время проверки', recorded);
      for (const [i, [name, one]] of old.entries()) {
        const mine = outgoing(packets, own).filter((p) => p.protocol === 'TCP' && p.from === one.port());
        // Правила встали ещё до ответа «подключено»; полсекунды — запас на разницу часов.
        const after = mine.filter((p) => p.time > from.at + 500 && p.time <= from.until);
        const ended = from.ended[i];
        // Сервер закрыл его сам или мы не увидели его начала — о блокировке это ничего не говорит.
        const usable = recorded && one.port() !== null && ended !== 'закрыл сервер' && mine.some((p) => p.time < from.at);
        const note = after.length ? `ушло: ${summary(after)}` : ended ? 'оборвано, пока включался VPN' : 'было открыто, но не отправило ни пакета';
        check(`соединение, ${name}: мимо VPN ничего не ушло`, usable || after.length ? after.length === 0 : null, usable || after.length ? note : one.port() === null ? 'не открылось, пропущено' : 'закончилось само, пропущено');
      }
    }
    await disconnect();
  }
}

async function testSwitches(config, base, adapter) {
  say('\nДесять переключений сети (адаптер выключается и включается)');
  await killSwitch(true);
  const first = await connect('best', config);
  check('подключение', first.ok, first.ok ? '' : `ошибка: ${first.error}`);
  const times = [];
  try {
    // Две неудачи — дальше ждать нечего.
    for (let i = 1; first.ok && i <= 10 && times.filter((ok) => !ok).length < 2; i++) {
      switchAdapter(adapter.guid, false);
      const lost = await waitFor((s) => s.state !== 'on', 15);
      switchAdapter(adapter.guid, true);
      const started = Date.now();
      const back = await waitFor((s) => s.state === 'on', 60);
      const seconds = ((Date.now() - started) / 1000).toFixed(1);
      const ok = lost?.state !== 'on' && back?.state === 'on' && ((await works()) || (await works()));
      times.push(ok);
      console.log(`    ${i} из 10: ${ok ? `${seconds} с` : 'не получилось'}`);
      lines.push(`    ${i} из 10: ${ok ? `${seconds} с` : 'не получилось'}`);
    }
  } finally {
    switchAdapter(adapter.guid, true);
  }
  if (first.ok) {
    check('после каждого переключения сайты работают', times.length === 10 && times.every(Boolean), `${times.filter(Boolean).length} из 10`);
    const now = await status();
    check('VPN включён, таймер сессии не сбросился', now.state === 'on' && now.since === first.since);
    const ip = await externalIp();
    check('внешний IP не ваш', ip !== null && ip !== base.ip);
  }
  await disconnect();
}

/** Запрос через ядро проверки задержек: SOCKS5 с паролем на 127.0.0.1. */
function throughSocks(port, user, password, host) {
  return new Promise((resolve) => {
    const socket = net.connect(port, '127.0.0.1');
    let step = 0;
    const done = (ok) => { socket.destroy(); resolve(ok); };
    const text = (value) => Buffer.from([value.length, ...Buffer.from(value)]);
    socket.setTimeout(8000, () => done(false));
    socket.on('error', () => done(false));
    socket.on('close', () => done(false));
    socket.on('connect', () => socket.write(Buffer.from([5, 1, 2])));
    socket.on('data', (data) => {
      step++;
      if (step === 1) socket.write(Buffer.concat([Buffer.from([1]), text(user), text(password)]));
      else if (step === 2) socket.write(Buffer.concat([Buffer.from([5, 1, 0, 3]), text(host), Buffer.from([0, 80])]));
      else if (step === 3) socket.write(`GET /generate_204 HTTP/1.1\r\nHost: ${host}\r\nConnection: close\r\n\r\n`);
      else done(/^HTTP\/1\.1 204/.test(data.toString('latin1')));
    });
  });
}

/** `servers` — несколько: один сервер может молчать и сам по себе, и это не наша ошибка. */
async function testProbeBypass(config, servers) {
  say('\nПроверка задержек при включённом VPN идёт мимо него');
  if (!servers.length) return check('есть сервер для проверки', null, 'все серверы на одних адресах, пропущено');
  const result = await connect('best', config);
  check('подключение', result.ok, result.ok ? '' : `ошибка: ${result.error}`);
  if (!result.ok) return disconnect();
  const own = ownAddresses();
  const capture = startCapture();
  const socket = net.connect(NAMES.pipe);
  let answered = [];
  try {
    const answer = await new Promise((resolve, reject) => {
      let text = '';
      socket.setTimeout(15000, () => reject(new Error('служба не ответила')));
      socket.on('error', reject);
      socket.on('connect', () => socket.write(JSON.stringify({ cmd: 'probe', items: servers.map(({ config }, i) => ({ server: `s${i + 1}`, config })) }) + '\n'));
      socket.on('data', (chunk) => { text += chunk; if (text.includes('\n')) resolve(JSON.parse(text.split('\n')[0])); });
    });
    if (answer.type === 'probe') answered = await Promise.all(servers.map((_, i) => throughSocks(answer.port, `r${i}-0`, answer.password, 'www.gstatic.com')));
  } finally {
    socket.destroy();
    const { packets } = capture.stop();
    const direct = outgoing(packets, own).filter((p) => servers.some(({ ips }) => ips.has(p.dst))).length;
    const alive = answered.filter(Boolean).length;
    check('серверы отвечают на проверку', alive > 0, `${alive} из ${servers.length}`);
    check('пакеты к нему шли через настоящий адаптер', direct > 0);
    await disconnect();
  }
}

async function testTxt(config) {
  say('\nЗапросы TXT через VLESS');
  const result = await connect('s1', config);
  check('подключение', result.ok, result.ok ? '' : `ошибка: ${result.error}`);
  let answers = 0;
  for (let i = 0; result.ok && i < 5; i++) if (otherRecords().txt !== null) answers++;
  if (result.ok) check('TXT отвечает', answers >= 4, `${answers} из 5`);
  await disconnect();
}

async function testUninstall(config, base) {
  say('\nУдаление: служба убита при включённом Kill Switch и удаляется');
  const dir = serviceDir();
  const exe = path.join(dir ?? '', 'abs-service.exe');
  if (!dir || !fs.existsSync(exe)) return check('файл службы найден', false);
  await killSwitch(true);
  const result = await connect('best', config);
  check('подключение', result.ok, result.ok ? '' : `ошибка: ${result.error}`);
  spawnSync('taskkill.exe', ['/F', '/PID', String(servicePid())], { stdio: 'ignore' });
  await sleep(300);
  if (result.ok) check('блокировка стоит и без службы', filterCount() > 0 && !(await opens('1.1.1.1', 443, 1500)));
  const removed = spawnSync(exe, ['uninstall'], { stdio: 'ignore', windowsHide: true }).status === 0;
  check('служба удалена', removed && serviceInfo() === null);
  check('правил Kill Switch не осталось', filterCount() === 0);
  check('интернет работает, внешний IP ваш', (await works()) && (await externalIp()) === base.ip);
  const installed = spawnSync(exe, ['install'], { stdio: 'ignore', windowsHide: true }).status === 0;
  const alive = installed && (await waitFor((s) => s.state === 'off', 15))?.state === 'off';
  check('служба поставлена обратно', alive, alive ? '' : 'запустите установщик из release/ ещё раз');
}

/**
 * Чем бы ни кончилась проверка, интернет должен работать: адаптер включён, правил нет, служба
 * запущена. `abs-service stop` снимает правила, даже если сама служба не отвечает.
 * `stop` — остановить службу в любом случае: с ней выключится VPN и забудется выбор приложений.
 */
function rescue(stop = false) {
  if (disabled) {
    try { switchAdapter(disabled, true); } catch { console.log('Адаптер не включился: Параметры → Сеть и Интернет → Дополнительные сетевые параметры → Включить'); }
  }
  try { openServers(); } catch { /* исчезнут после перезагрузки */ }
  spawnSync('pktmon.exe', ['stop'], { stdio: 'ignore', windowsHide: true });
  let left = 1;
  try { left = filterCount(); } catch { /* не узнали: снимаем на всякий случай */ }
  if (left > 0 || stop) spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', RESCUE], { stdio: 'ignore', windowsHide: true });
  spawnSync('sc.exe', ['start', NAMES.service], { stdio: 'ignore', windowsHide: true });
  return left > 0;
}

/**
 * Программа, которая закроет соединения, пока её последние данные ещё не дошли. Перед закрытием пакетам
 * ставится срок жизни в один узел: дальше роутера они не уходят, сервер молчит, и Windows повторяет
 * данные около 10 секунд, хотя программы уже нет.
 */
async function closingProgram(host, port = 443) {
  const code = [
    `$all = 1..4 | ForEach-Object { $s = New-Object Net.Sockets.Socket([Net.Sockets.AddressFamily]::InterNetwork, [Net.Sockets.SocketType]::Stream, [Net.Sockets.ProtocolType]::Tcp); $s.Connect('${host}', ${port}); $s }`,
    '[Console]::Out.WriteLine((($all | ForEach-Object { $_.LocalEndPoint.Port }) -join " ")); [Console]::Out.Flush(); [void][Console]::In.ReadLine()',
    '$all | ForEach-Object { $_.Ttl = 1; [void]$_.Send((New-Object byte[] 700)); $_.Close() }',
    '[Console]::Out.WriteLine("ok"); [Console]::Out.Flush(); Start-Sleep 60',
  ].join('; ');
  const child = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', code], { windowsHide: true, stdio: ['pipe', 'pipe', 'ignore'] });
  child.on('error', () => {});
  child.stdin.on('error', () => {});
  const lines = readline.createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const line = () => Promise.race([lines.next().then(({ value }) => value ?? ''), sleep(8000).then(() => '')]);
  const ports = new Set((await line()).split(' ').map(Number).filter(Boolean));
  return {
    ports,
    /** Закрывает соединения и саму программу. Ответ — сколько соединений Windows ещё ведёт без неё. */
    async die() {
      child.stdin.write('\n');
      const closed = (await line()) === 'ok';
      spawnSync('taskkill.exe', ['/F', '/PID', String(child.pid)], { stdio: 'ignore' });
      return closed ? this.left() : 0;
    },
    left: () => connections().filter((c) => c.protocol === 'TCP' && c.pid === child.pid && ports.has(Number(c.port))).length,
  };
}

/** Данные уже закрытой программы: Kill Switch не должен выпускать и их. */
async function testTails(config, adapter) {
  say('\nПрограмма закрыта, а Windows ещё досылает её данные');
  const own = ownAddresses();
  await killSwitch(true);
  const host = (await opens('9.9.9.9', 443, 1500)) ? '9.9.9.9' : '1.1.1.1';
  const capture = startCapture();
  const marks = [await beacon(adapter.gateway)];
  let [plain, second, on] = [null, null, null];
  try {
    // Контроль: без VPN хвост живёт дольше, чем включается VPN. Иначе проверять нечего.
    plain = await closingProgram(host);
    plain.kept = await plain.die();
    plain.at = Date.now();
    await sleep(10000);
    second = await closingProgram(host);
    second.kept = await second.die();
    second.at = Date.now();
    const result = await connect('best', config);
    check('подключение с Kill Switch', result.ok, result.ok ? '' : `ошибка: ${result.error}`);
    if (!result.ok) return;
    on = Date.now();
    second.rest = second.left();
    await sleep(Math.max(3000, second.at + 10000 - on));
    marks.push(await beacon(adapter.gateway));
  } finally {
    const { packets } = capture.stop();
    if (on) {
      const recorded = marks.length === 2 && marks.every((m) => beaconSeen(packets, own, adapter.gateway, m));
      check('запись шла всё время проверки', recorded);
      const data = (ports, from, to) => outgoing(packets, own).filter((p) => p.protocol === 'TCP' && ports.has(p.from) && p.time > from && p.time <= to);
      // Полсекунды — запас на разницу часов.
      const wait = on - second.at + 500;
      const control = data(plain.ports, plain.at + wait, plain.at + 10000).length;
      const after = data(second.ports, on + 500, second.at + 10000);
      const usable = recorded && plain.kept > 0 && second.kept > 0 && control > 0;
      say(`  без VPN за то же время Windows дослала пакетов: ${control}`);
      check('мимо VPN данные закрытой программы не ушли', usable || after.length ? recorded && after.length === 0 : null, after.length ? `ушло: ${summary(after, (p) => p.kind ?? '')}` : usable ? `соединений было ${second.kept}, после включения осталось ${second.rest}` : 'Windows закончила раньше, пропущено');
    }
    await disconnect();
  }
}

/** Этап 7. Каждая часть сама подключается и отключается; сбой одной не отменяет остальные. */
async function testNetwork(sub, base, only) {
  const config = sub.balancer ?? sub.vless ?? sub.hysteria;
  if (!config) return check('есть сервер для проверки Kill Switch', null, 'пропущено');
  const adapter = realAdapter();
  if (only === 'old') {
    try {
      await testOldConnections(config, adapter);
      return await testTails(config, adapter);
    } finally { await killSwitch(false); }
  }
  say(`  Дальше проверка выключает и включает адаптер «${adapter.name}». Если он остался выключен:`);
  say(`  Enable-NetAdapter -Name '${adapter.name}'`);
  const busy = await sub.ips(config);
  const others = [];
  for (const candidate of sub.singles.slice(0, 20)) {
    const ips = await sub.ips(candidate);
    if (ips.size && ![...ips].some((ip) => busy.has(ip))) others.push({ config: candidate, ips });
    if (others.length === 5) break;
  }
  const parts = [
    ['Kill Switch', () => testKillSwitch(config, base, adapter)],
    ['старые соединения', () => testOldConnections(config, adapter)],
    ['данные закрытой программы', () => testTails(config, adapter)],
    ['смена сети', () => testSwitches(config, base, adapter)],
    ['проверка задержек', () => testProbeBypass(config, others)],
    ['TXT', () => (sub.vless ? testTxt(sub.vless) : null)],
    ['удаление', () => testUninstall(config, base)],
  ];
  for (const [name, run] of parts) {
    try { await run(); } catch (error) {
      check(`${name}: проверка дошла до конца`, false, error.message);
      await disconnect();
    }
    try { await killSwitch(false); } catch { /* службы нет */ }
  }
}

// ---------------------------------------------------------------- «Приложения»

/**
 * Вторая программа для проверки: есть в любой Windows. Первая — сам этот скрипт (node).
 * Путь — с настоящими буквами: ядро различает большие и маленькие, а SystemRoot бывает «C:\WINDOWS».
 */
const CURL = (() => {
  const file = path.join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'curl.exe');
  try { return fs.realpathSync.native(file); } catch { return file; }
})();

async function chooseApps(mode, apps, more = {}) {
  const answer = await ask({ cmd: 'set_apps', mode, apps, ...more });
  if (answer.type !== 'ok') throw new Error('служба не приняла выбор приложений. Установите свежую тестовую сборку из release/');
}

/**
 * Внешний адрес, каким его видит curl, и на чём он застрял, если не узнал: имя, соединение, ответ.
 * Отзыв сертификата не проверяем: его спрашивает другая программа.
 */
function curlTry(timeout, file = CURL) {
  return new Promise((resolve) => {
    execFile(file, ['-4', '-s', '--ssl-no-revoke', '-m', String(timeout), '-w', '\n%{time_namelookup} %{time_connect} %{time_appconnect}', 'https://icanhazip.com'], { windowsHide: true }, (error, out) => {
      const [ip = '', times = ''] = String(out ?? '').trim().split(/\s*\n/).slice(-2);
      const [name, connect, secure] = (net.isIPv4(ip) ? times : String(out ?? '').trim()).split(' ').map(Number);
      const stage = !name ? 'не нашёл адрес сайта' : !connect ? 'не соединился' : !secure ? 'соединился, но не договорился о шифровании' : 'не дождался ответа';
      resolve(!error && net.isIPv4(ip) ? { ip } : { ip: null, why: `${stage}, код ${error?.code ?? '?'}` });
    });
  });
}
const curlIp = async (timeout = 8, file = CURL) => (await curlTry(timeout, file)).ip;

/** То же для node. */
async function nodeTry() {
  const started = Date.now();
  const found = await dns.promises.lookup('icanhazip.com', { family: 4 }).then(() => true, () => false);
  const took = ((Date.now() - started) / 1000).toFixed(1);
  const ip = await externalIp();
  return ip ? { ip } : { ip, why: found ? `адрес сайта нашёл за ${took} с, но ответа не дождался` : `не нашёл адрес сайта за ${took} с` };
}

/** Серверы STUN. Google подписка пускает через VPN, остальные нужны, если провайдер его не пропускает. */
const STUN = [['stun.l.google.com', 19302], ['stun.cloudflare.com', 3478], ['stun.sipgate.net', 3478]];

/** Внешний адрес, каким его видно по UDP (STUN, как у звонков и игр). null — ни один сервер не ответил. */
async function udpIp(servers = STUN) {
  return (await Promise.all(servers.map(([name, port]) => stun(name, port)))).find(Boolean) ?? null;
}

async function stun(name, port) {
  const host = (await dns.promises.lookup(name, { family: 4 }).catch(() => null))?.address;
  if (!host) return null;
  return new Promise((resolve) => {
    const socket = dgram.createSocket('udp4');
    const done = (ip) => { clearTimeout(timer); clearInterval(again); try { socket.close(); } catch { /* уже закрыт */ } resolve(ip); };
    const cookie = Buffer.from([0x21, 0x12, 0xa4, 0x42]);
    const query = Buffer.concat([Buffer.from([0, 1, 0, 0]), cookie, Buffer.from('absvpn-check')]);
    const send = () => socket.send(query, port, host, () => {});
    const timer = setTimeout(() => done(null), 5000);
    const again = setInterval(send, 1000);
    socket.on('error', () => done(null));
    socket.on('message', (data) => {
      for (let at = 20; at + 4 <= data.length; at += 4 + Math.ceil(data.readUInt16BE(at + 2) / 4) * 4) {
        // XOR-MAPPED-ADDRESS, IPv4.
        if (data.readUInt16BE(at) === 0x20 && data.length >= at + 12 && data[at + 5] === 1) return done([...data.subarray(at + 8, at + 12)].map((b, i) => b ^ cookie[i]).join('.'));
      }
      done(null);
    });
    send();
  });
}

/**
 * Сколько адресов новых сайтов нашлось и как быстро. Имена каждый раз разные: на прежние Windows
 * ответила бы из памяти. Все они ведут на 1.1.1.1.
 */
async function newNames(count = 5) {
  const times = [];
  for (let i = 0; i < count; i++) {
    const started = Date.now();
    const found = await dns.promises.lookup(`t${Date.now().toString(36)}${i}.1.1.1.1.sslip.io`, { family: 4 }).then(() => true, () => false);
    if (found) times.push(Date.now() - started);
  }
  const worst = times.length ? `, самый долгий за ${(Math.max(...times) / 1000).toFixed(1)} с` : '';
  return { ok: times.length === count, text: `${times.length} из ${count}${worst}` };
}

/** Закрывает дорогу до серверов VPN: пакеты к ним уходят в локальную сеть, где их никто не ждёт. */
function closeServers(adapter, ips) {
  closed = ips.map((ip) => ({ prefix: net.isIPv4(ip) ? `${ip}/32` : `${ip}/128`, hop: net.isIPv4(ip) ? '0.0.0.0' : '::' }));
  // ActiveStore: после перезагрузки этих маршрутов нет, даже если проверку прервали.
  ps(`$i = (Get-NetAdapter | Where-Object InterfaceGuid -eq '${adapter.guid}').ifIndex; foreach ($r in ($env:ABS_ROUTES | ConvertFrom-Json)) { New-NetRoute -DestinationPrefix $r.prefix -InterfaceIndex $i -NextHop $r.hop -RouteMetric 0 -PolicyStore ActiveStore -ErrorAction SilentlyContinue | Out-Null }; exit 0`, { ABS_ROUTES: JSON.stringify(closed) });
}
function openServers() {
  if (!closed.length) return;
  ps("foreach ($r in ($env:ABS_ROUTES | ConvertFrom-Json)) { Remove-NetRoute -DestinationPrefix $r.prefix -NextHop $r.hop -Confirm:$false -ErrorAction SilentlyContinue }; exit 0", { ABS_ROUTES: JSON.stringify(closed) });
  closed = [];
}

/** Кто сейчас идёт через VPN: node, curl и UDP у node. */
async function checkSplit(base, mode) {
  const now = await status();
  check('служба показывает этот выбор', now.split?.mode === mode && now.split?.count === 1);
  const [node, curl, udp] = await Promise.all([externalIp(), curlIp(), udpIp(mode === 'except' ? STUN.slice(0, 1) : STUN)]);
  const through = mode === 'except' ? node : curl;
  const past = mode === 'except' ? curl : node;
  check('программа через VPN: внешний IP не ваш', through !== null && through !== base.ip, through === null ? 'адрес не узнали' : '');
  check('программа без VPN: внешний IP ваш', past === base.ip, past === null ? 'адрес не узнали' : '');
  if (udp === null && mode === 'except') check('UDP идёт туда же', null, 'через VPN сервер STUN не ответил: мимо VPN ничего не ушло, но и дорогу не проверить');
  else if (udp === null) check('UDP идёт туда же', base.udp ? false : null, base.udp ? 'без VPN сервер STUN отвечал, а теперь нет' : 'сервер STUN не отвечает и без VPN');
  else check('UDP идёт туда же', mode === 'except' ? udp !== base.ip : udp === base.ip);
  const seen = resolverSeen();
  check('DNS идёт не через провайдера', seen !== null && seen !== base.resolver, seen === null ? 'имя не разрешилось' : '');
  const names = await newNames();
  check('адреса новых сайтов находятся', names.ok, names.text);
  const other = otherRecords();
  check('TXT отвечает и идёт через VPN', other.txt !== null && other.txt !== base.other.txt, other.txt === null ? 'нет ответа' : '');
  check('SRV отвечает', other.srv);
  for (const server of base.localDns) check('запрос DNS на роутер мимо VPN заблокирован', !(await rawDns(server)));
  check('IPv6 не проходит', !(await ipv6Works()), base.ipv6 ? '' : 'в вашей сети IPv6 нет: проверка формальная');
}

/**
 * Дороги программ после перезапуска. Не ответили сразу — спрашиваем ещё: сервер мог задуматься.
 * Но ответ с чужой дороги — ошибка с первого раза.
 */
async function sameRoads(base) {
  const started = Date.now();
  const left = new Set(['node через VPN', 'curl без VPN']);
  while (left.size && Date.now() - started < 30000) {
    const [node, curl] = await Promise.all([left.has('node через VPN') ? externalIp() : null, left.has('curl без VPN') ? curlIp() : null]);
    if (node === base.ip) return { ok: false, text: 'node вышел мимо VPN' };
    if (curl && curl !== base.ip) return { ok: false, text: 'curl вышел через VPN' };
    if (node) left.delete('node через VPN');
    if (curl) left.delete('curl без VPN');
  }
  const took = `${((Date.now() - started) / 1000).toFixed(1)} с`;
  return { ok: !left.size, text: left.size ? `не ответили за ${took}: ${[...left].join(', ')}` : `за ${took}` };
}

/** Меняет выбор на ходу. Программа, которая идёт через VPN и до, и после, наружу выйти не должна. */
async function changeApps(mode, apps, since, more = {}) {
  const started = Date.now();
  await chooseApps(mode, apps, more);
  await sleep(300);
  const now = await waitFor((s) => s.state === 'on' && (apps.length ? s.split?.mode === mode && s.split.count === apps.length : !s.split), 45);
  check('новый выбор включился сам', now?.state === 'on', `${((Date.now() - started) / 1000).toFixed(1)} с`);
  check('таймер сессии не сбросился', now?.since === since);
}

/**
 * Три копии curl в своих папках: программа, её помощник в другой папке и игра внутри папки программы.
 * Помощник идёт вместе с программой, а игра — только если отметили её саму.
 */
async function testHelpers(base, since) {
  say('\n«Приложения»: помощник программы и игра внутри магазина игр');
  const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'abs-live-')));
  try {
    const place = (...names) => {
      const folder = path.join(root, ...names);
      fs.mkdirSync(folder, { recursive: true });
      fs.copyFileSync(CURL, path.join(folder, 'curl.exe'));
      return `${folder}\\`;
    };
    const [store, helper, game] = [place('Store'), place('Data'), place('Store', 'steamapps', 'common', 'Game')];
    const more = { helpers: [helper], apart: [path.join(root, 'Store', 'steamapps', 'common') + '\\'] };
    /** Кто из них должен выйти без VPN; остальные — через VPN. */
    const roads = async (past) => {
      for (const [name, folder] of [['программа', store], ['её помощник', helper], ['игра', game]]) {
        const ip = await curlIp(8, path.join(folder, 'curl.exe'));
        const direct = past.includes(folder);
        check(`${name}: ${direct ? 'без VPN' : 'через VPN'}`, ip !== null && (ip === base.ip) === direct, ip === null ? 'адрес не узнали' : '');
      }
    };
    say('без VPN — программа, игра не отмечена');
    await changeApps('except', [store], since, more);
    await roads([store, helper]);
    say('без VPN — программа и игра');
    await changeApps('except', [store, game], since, more);
    await roads([store, helper, game]);
    say('через VPN — только программа, игра не отмечена');
    await changeApps('only', [store], since, more);
    await roads([game]);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

/** Сервер не отвечает при включённом Kill Switch: без связи только программы, которые идут через VPN. */
async function outage(mode, base, adapter, servers) {
  say(`\n«Приложения» (${mode === 'except' ? 'все, кроме curl' : 'только curl'}): сервер перестал отвечать, Kill Switch включён`);
  const own = ownAddresses();
  await chooseApps(mode, [CURL]);
  await sleep(300);
  const on = await waitFor((s) => s.state === 'on' && s.split?.mode === mode, 45);
  if (on?.state !== 'on') return check('подключение', false);
  // Ядро само принимает соединение раньше, чем дойдёт до сервера: верим только настоящему ответу.
  const page = async () => {
    const [, answer] = await Promise.all([opens('9.9.9.9', 443, 1500), get('https://www.gstatic.com/generate_204', { timeout: 4000 })]);
    return answer !== null;
  };
  const through = mode === 'except' ? page : async () => (await curlIp(4)) !== null;
  const past = mode === 'except' ? () => curlTry(6) : nodeTry;
  const capture = startCapture();
  const from = Date.now();
  let packets;
  const first = await beacons(adapter.gateway);
  let last;
  try {
    closeServers(adapter, servers);
    let down = null;
    // Без запросов служба не узнает, что сервер молчит: программы продолжают работать, как обычно.
    while (!down?.blocked && Date.now() - from < 90000) { await Promise.all([curlIp(3), externalIp()]); down = await status(); }
    check('служба заметила, что сервер не отвечает', down?.blocked === true, `${((Date.now() - from) / 1000).toFixed(0)} с`);
    check('ядро работает дальше, выбор на месте', down?.split?.mode === mode);
    const names = await newNames();
    check('адреса новых сайтов находятся', names.ok, names.text);
    let ok = 0;
    let leaked = 0;
    const why = [];
    for (let i = 0; i < 6; i++) {
      const [a, b] = await Promise.all([past(), through(), rawDns('8.8.8.8', 1500), ...base.localDns.map((server) => rawDns(server, 1500))]);
      if (a.ip === base.ip) ok++;
      else why.push(`попытка ${i + 1}: ${a.why ?? 'чужой адрес'}`);
      if (b) leaked++;
    }
    check('программа без VPN открывает сайты', ok >= 5, [`${ok} из 6`, ...why].join('; '));
    check('программа через VPN без интернета', leaked === 0);
  } finally {
    last = await beacons(adapter.gateway);
    packets = capture.stop().packets;
    openServers();
  }
  const { ok: recorded, text } = recordedAll(packets, own, adapter.gateway, first, last);
  check('запись шла всё время проверки', recorded, recorded ? '' : `${text}; строкам об утечках ниже верить нельзя`);
  // В «Только выбранные» node идёт без VPN, но его DNS всё равно не должен уйти открытым.
  const plain = marked(packets, own, base, from, Date.now()).filter((p) => p.port === 53);
  check('адреса сайтов открытым текстом не ушли', recorded && plain.length === 0, plain.length ? `ушло: ${summary(plain)}` : '');
  if (mode === 'except') {
    const direct = outgoing(packets, own).filter((p) => p.dst === '9.9.9.9');
    check('программа через VPN мимо него ничего не отправила', recorded && direct.length === 0, direct.length ? `ушло: ${summary(direct)}` : '');
  }
  const again = await waitFor((s) => s.state === 'on' && !s.blocked, 60);
  check('сервер вернулся: VPN работает', again?.state === 'on' && !again.blocked);
  check('таймер сессии не сбросился', again?.since === on.since);
  const node = await externalIp();
  check('внешний IP у node', mode === 'except' ? node !== null && node !== base.ip : node === base.ip, mode === 'except' ? 'не ваш' : 'ваш');
}

/** Тестовая сборка: служба молчит на вопросы Windows о сайтах, как если бы ей мешала другая программа. */
async function muteDns(on) {
  const answer = await ask({ cmd: 'mute_dns', on });
  if (answer.type !== 'ok') throw new Error('служба не знает команды mute_dns. Установите свежую тестовую сборку из release/');
}

/**
 * VPN работает, а Windows через службу адресов сайтов не получает: служба должна заметить это до
 * «Защищено» и пустить DNS прямо через VPN. Ядро при этом меняется дважды подряд, поэтому
 * Kill Switch включён, а трафик записываем.
 */
async function testDeaf(config, base, adapter) {
  say('\n«Приложения»: служба не отвечает Windows на DNS, Kill Switch включён');
  const LINE = 'пускаем её DNS прямо через VPN';
  const noticed = (from) => serviceLog().some((line) => Number(line.split(' ')[0]) * 1000 >= from - 1000 && line.includes(LINE));
  try {
    await killSwitch(true);
    await chooseApps('except', [CURL]);
    const on = await connect('s1', config);
    check('подключение', on.ok, on.ok ? '' : `ошибка: ${on.error}`);
    if (!on.ok) return;
    const own = ownAddresses();
    const capture = startCapture();
    const from = Date.now();
    let packets = [];
    let [first, last] = [[], []];
    let quiet = () => {};
    let deaf = false;
    try {
      first = await beacons(adapter.gateway);
      quiet = spray('8.8.8.8');
      await muteDns(true);
      const xray = xrayPid(servicePid());
      if (xray) spawnSync('taskkill.exe', ['/F', '/PID', String(xray)], { stdio: 'ignore' });
      await sleep(700);
      let now = null;
      while (!deaf && now?.state !== 'on' && Date.now() - from < 45000) { await sleep(200); now = await status(); deaf = noticed(from); }
    } finally {
      quiet();
      const again = await waitFor((s) => s.state === 'on', 60);
      check('VPN вернулся с тем же выбором', again?.state === 'on' && again?.split?.mode === 'except');
      check('таймер сессии не сбросился', again?.since === on.since);
      last = await beacons(adapter.gateway);
      packets = capture.stop().packets;
    }
    check('служба заметила помеху и пустила DNS прямо через VPN', deaf);
    const recorded = recordedAll(packets, own, adapter.gateway, first, last);
    const found = marked(packets, own, base, from, Date.now());
    check('пробные запросы мимо VPN не ушли', recorded.ok && found.length === 0, found.length ? `ушло: ${summary(found)}` : recorded.text);
    if (!deaf) return;
    await checkSplit(base, 'except');

    say('\n«Приложения»: то же, только curl');
    await changeApps('only', [CURL], on.since);
    await checkSplit(base, 'only');

    await disconnect();
    await muteDns(false);
    const second = Date.now();
    const clean = await connect('s1', config);
    check('помехи нет: DNS снова идёт через службу', clean.ok && !noticed(second), clean.ok ? '' : `ошибка: ${clean.error}`);
  } finally {
    try { await muteDns(false); } catch { /* службы нет: перезапуск это и так отменяет */ }
    try { await chooseApps('except', []); } catch { /* службы нет */ }
    await disconnect();
    try { await killSwitch(false); } catch { /* службы нет */ }
  }
}

/** Только обрыв сервера с выбором программ: `modes` — какие режимы проверять. */
async function testOutages(sub, base, modes) {
  const config = sub.vless ?? sub.hysteria ?? sub.balancer;
  if (!config || !fs.existsSync(CURL)) return check('есть сервер и curl для проверки обрыва', null, 'пропущено');
  const adapter = realAdapter();
  const servers = [...await sub.ips(config)];
  try {
    await chooseApps(modes[0], [CURL]);
    const result = await connect('s1', config);
    check('подключение', result.ok, result.ok ? '' : `ошибка: ${result.error}`);
    if (!result.ok) return;
    await killSwitch(true);
    for (const mode of modes) await outage(mode, base, adapter, servers);
  } finally {
    openServers();
    try { await chooseApps('except', []); } catch { /* службы нет */ }
    await disconnect();
    try { await killSwitch(false); } catch { /* службы нет */ }
  }
  check('«Отключить» снимает блокировку', filterCount() === 0 && (await status()).blocked === false);
}

/** Внешний адрес, каким его видит один сайт. Соединение каждый раз новое. */
async function ipAt(host) {
  const answer = await get(host === 'ipinfo.io' ? 'https://ipinfo.io/ip' : `https://${host}`, { family: 4 });
  return answer?.status === 200 && net.isIPv4(answer.body) ? answer.body : null;
}

/** Меняет выбор сайтов и локаций на ходу. `servers` — элементы подписки для локаций. */
async function changeSites(sites, since, { apps = [], places = {}, servers = {} } = {}) {
  await chooseApps('except', apps, { places, sites, servers });
  await sleep(300);
  const count = sites.sites.length;
  const now = await waitFor((s) => s.state === 'on' && (count ? s.sites?.mode === sites.mode && s.sites.count === count : !s.sites), 45);
  check('новый выбор включился сам', now?.state === 'on' && (now.sites?.count ?? 0) === count);
  check('таймер сессии не сбросился', now?.since === since);
}

/**
 * «Сайты» и свои локации. Два сайта называют внешний адрес: icanhazip.com выбираем, ipinfo.io — нет.
 * Сами адреса в отчёт не попадают.
 */
async function testSites(sub, base) {
  const [CHOSEN, OTHER] = ['icanhazip.com', 'ipinfo.io'];
  const config = sub.vless ?? sub.hysteria ?? sub.balancer;
  if (!config) return check('есть сервер для проверки «Сайтов»', null, 'пропущено');
  const adapter = realAdapter();
  /** Дороги обоих сайтов: `past` — мимо VPN, иначе адрес, которого ждём, или просто «не ваш». */
  const roads = async (chosen, other) => {
    for (const [name, host, want] of [['выбранный сайт', CHOSEN, chosen], ['остальные сайты', OTHER, other]]) {
      const ip = await ipAt(host);
      const ok = ip === null ? false : want === 'past' ? ip === base.ip : want === 'vpn' ? ip !== base.ip : ip === want;
      check(`${name}: ${want === 'past' ? 'без VPN' : want === 'vpn' ? 'через VPN' : 'через свою локацию'}`, ok, ip === null ? 'адрес не узнали' : '');
    }
  };
  try {
    say('\n«Сайты»: подготовка, ищем вторую локацию с другим адресом');
    let place = null;
    const first = await connect('s1', config);
    check('подключение', first.ok, first.ok ? '' : `ошибка: ${first.error}`);
    if (!first.ok) return;
    const main = await ipAt(CHOSEN);
    for (const candidate of sub.singles.filter((one) => one !== config).slice(0, 6)) {
      const tried = await connect('s2', candidate, 20);
      const ip = tried.ok ? await ipAt(CHOSEN) : null;
      if (ip && ip !== main && ip !== base.ip) { place = { config: candidate, ip }; break; }
    }
    check('вторая локация нашлась', place ? true : null, place ? '' : 'локации проверить не на чем');

    say('\n«Сайты»: все, кроме одного');
    const on = await connect('s1', config);
    if (!on.ok) return check('подключение', false, `ошибка: ${on.error}`);
    await changeSites({ mode: 'except', sites: [CHOSEN], places: {} }, on.since);
    await roads('past', 'vpn');
    const seen = resolverSeen();
    check('DNS остальных сайтов идёт не через провайдера', seen !== null && seen !== base.resolver, seen === null ? 'имя не разрешилось' : '');
    for (const server of base.localDns) check('запрос DNS на роутер мимо VPN заблокирован', !(await rawDns(server)));
    check('IPv6 не проходит', !(await ipv6Works()), base.ipv6 ? '' : 'в вашей сети IPv6 нет: проверка формальная');

    say('\n«Сайты»: только один');
    await changeSites({ mode: 'only', sites: [CHOSEN], places: {} }, on.since);
    await roads('vpn', 'past');

    if (place) {
      const servers = { s2: place.config };
      say('\n«Сайты»: у выбранного своя локация');
      await changeSites({ mode: 'except', sites: [CHOSEN], places: { [CHOSEN]: 's2' } }, on.since, { servers });
      await roads(place.ip, 'vpn');

      say('\n«Приложения»: своя локация у curl, она сильнее выбора сайтов');
      await changeSites({ mode: 'except', sites: [CHOSEN], places: {} }, on.since, { apps: [CURL], places: { [CURL]: 's2' }, servers });
      const curl = await curlIp();
      check('curl открывает выбранный сайт через свою локацию', curl === place.ip, curl === null ? 'адрес не узнали' : '');
      await roads('past', 'vpn');
    }

    say('\n«Сайты»: убитое ядро с Kill Switch');
    await changeSites({ mode: 'except', sites: [CHOSEN], places: {} }, on.since);
    await killSwitch(true);
    const own = ownAddresses();
    const capture = startCapture();
    const from = Date.now();
    const begin = await beacons(adapter.gateway);
    const quiet = spray('8.8.8.8');
    let packets = [];
    let last = [];
    try {
      const xray = xrayPid(servicePid());
      if (xray) spawnSync('taskkill.exe', ['/F', '/PID', String(xray)], { stdio: 'ignore' });
      await sleep(700);
      const again = await waitFor((s) => s.state === 'on', 60);
      check('VPN вернулся с тем же выбором', !!xray && again?.state === 'on' && again.sites?.count === 1);
      await roads('past', 'vpn');
    } finally {
      quiet();
      last = await beacons(adapter.gateway);
      packets = capture.stop().packets;
    }
    const recorded = recordedAll(packets, own, adapter.gateway, begin, last);
    const found = marked(packets, own, base, from, Date.now());
    check('пробные запросы мимо VPN не ушли', recorded.ok && found.length === 0, found.length ? `ушло: ${summary(found)}` : recorded.text);
    await killSwitch(false);

    say('\n«Сайты»: ничего не выбрано');
    await changeSites({ mode: 'except', sites: [], places: {} }, on.since);
    await roads('vpn', 'vpn');
  } finally {
    try { await chooseApps('except', []); } catch { /* службы нет */ }
    await disconnect();
    try { await killSwitch(false); } catch { /* службы нет */ }
  }
}

async function testApps(sub, base) {
  // Без балансера: у одного сервера дорогу закрыть проще и вернее.
  const config = sub.vless ?? sub.hysteria ?? sub.balancer;
  if (!config) return check('есть сервер для проверки «Приложений»', null, 'пропущено');
  if (!fs.existsSync(CURL)) return check('curl есть в Windows', null, 'нет, пропущено');
  const adapter = realAdapter();
  const servers = [...await sub.ips(config)];
  say('\n«Приложения»: все, кроме curl');
  base.udp = await udpIp();
  const plain = await curlIp();
  check('без VPN обе программы видят ваш IP', plain === base.ip, plain === null ? 'curl не узнал адрес' : '');
  try {
    await chooseApps('except', [CURL]);
    const result = await connect('s1', config);
    check('подключение', result.ok, result.ok ? `${(result.ms / 1000).toFixed(1)} с` : `ошибка: ${result.error}`);
    if (!result.ok) return;
    await checkSplit(base, 'except');

    say('\n«Приложения»: только curl, переключение на ходу');
    await changeApps('only', [CURL], result.since);
    await checkSplit(base, 'only');

    await testHelpers(base, result.since);

    say('\n«Приложения»: ничего не выбрано');
    await changeApps('only', [], result.since);
    const [node, curl] = await Promise.all([externalIp(), curlIp()]);
    check('через VPN идут обе программы', node !== null && node !== base.ip && curl !== null && curl !== base.ip);

    say('\n«Приложения»: смена выбора и убитое ядро с Kill Switch');
    await killSwitch(true);
    const own = ownAddresses();
    const capture = startCapture();
    const from = Date.now();
    const first = await beacons(adapter.gateway);
    let last = [];
    const quiet = spray('8.8.8.8');
    let packets = [];
    try {
      await changeApps('except', [CURL], result.since);
      const xray = xrayPid(servicePid());
      if (xray) spawnSync('taskkill.exe', ['/F', '/PID', String(xray)], { stdio: 'ignore' });
      await sleep(700);
      const again = await waitFor((s) => s.state === 'on', 60);
      check('ядро убито: VPN вернулся с тем же выбором', !!xray && again?.state === 'on' && again?.split?.mode === 'except');
      const roads = await sameRoads(base);
      check('у программ прежняя дорога', roads.ok, roads.text);
    } finally {
      quiet();
      last = await beacons(adapter.gateway);
      packets = capture.stop().packets;
    }
    const recorded = recordedAll(packets, own, adapter.gateway, first, last);
    const found = marked(packets, own, base, from, Date.now());
    check('пробные запросы мимо VPN не ушли', recorded.ok && found.length === 0, found.length ? `ушло: ${summary(found)}` : recorded.text);

    for (const mode of ['except', 'only']) await outage(mode, base, adapter, servers);
  } finally {
    openServers();
    try { await chooseApps('except', []); } catch { /* службы нет */ }
    await disconnect();
    try { await killSwitch(false); } catch { /* службы нет */ }
  }
  await testDeaf(config, base, adapter);
  check('«Отключить» снимает блокировку', filterCount() === 0 && (await status()).blocked === false);
  check('внешний IP снова ваш', (await externalIp()) === base.ip);
  say('  Выбор, сделанный в самом приложении, проверка не меняет.');
}

/** Папка, куда установлена служба. */
// ---------------------------------------------------------------- скорость

const middle = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];
const inMs = (list) => (list.length ? `${middle(list)} мс (${Math.min(...list)}–${Math.max(...list)})` : 'не измерили');
const inSeconds = (ms) => (ms === null ? '—' : (ms / 1000).toFixed(1));
const NAMES_TO_FIND = ['wikipedia.org', 'github.com', 'mozilla.org', 'debian.org', 'python.org', 'reddit.com', 'stackoverflow.com', 'bbc.com', 'nasa.gov', 'imdb.com'];

/** Поиск адреса сайта, которого ещё нет в памяти компьютера. С VPN на вопрос отвечает раздел dns подписки. */
async function findNames() {
  const times = [];
  for (const name of NAMES_TO_FIND) {
    const resolver = new dns.promises.Resolver({ timeout: 4000, tries: 1 });
    resolver.setServers(['1.1.1.1']);
    const begun = Date.now();
    try { await resolver.resolve4(name); times.push(Date.now() - begun); } catch { /* не ответил */ }
  }
  return times;
}

/** Новое соединение с сайтом и короткий ответ. */
async function openSite(count = 6) {
  const times = [];
  for (let i = 0; i < count; i++) {
    const begun = Date.now();
    if (await works()) times.push(Date.now() - begun);
  }
  return times;
}

/** Откуда качаем. Первый сайт отдаёт не всем: отказал — пробуем второй. */
const FILES = ['https://speed.cloudflare.com/__down?bytes=50000000', 'https://cachefly.cachefly.net/50mb.test'];

/**
 * Мегабит в секунду: четыре загрузки сразу, не дольше пяти секунд и не больше 200 МБ — это трафик
 * подписки. Разгон (первая секунда) не считается. Больше 50 МБ одним файлом сайт не отдаёт.
 */
async function download() {
  const answers = [];
  for (const file of FILES) {
    const { speed, why } = await downloadFrom(file);
    if (speed !== null) return `${speed} Мбит/с`;
    answers.push(why);
  }
  return `не измерили (${answers.join('; ')})`;
}

async function downloadFrom(file) {
  let why = 'нет ответа';
  const begun = Date.now();
  const late = () => Date.now() - begun > 5000 || total > 200e6;
  let total = 0, counted = 0, from = null, until = null;
  const one = () => new Promise((resolve) => {
    const request = https.get(file, { family: 4, timeout: 5000, agent: false, headers: { 'User-Agent': 'curl/8' } }, (response) => {
      if (response.statusCode !== 200) { why = `сайт ответил ${response.statusCode}`; request.destroy(); return; }
      why = 'слишком медленно';
      response.on('data', (chunk) => {
        total += chunk.length;
        if (Date.now() - begun > 1000) {
          if (from === null) from = Date.now(); else counted += chunk.length;
          until = Date.now();
        }
        if (late()) request.destroy();
      });
      response.on('error', () => {});
    });
    const stop = setTimeout(() => request.destroy(), Math.max(0, begun + 5500 - Date.now()));
    request.on('timeout', () => request.destroy());
    request.on('error', () => {});
    request.on('close', () => { clearTimeout(stop); resolve(total); });
  });
  const line = async () => {
    for (let before = -1; !late();) {
      const now = await one();
      if (now === before) return; // не отдаёт: не спрашиваем без конца
      before = now;
    }
  };
  await Promise.all([line(), line(), line(), line()]);
  const seconds = from === null ? 0 : (until - from) / 1000;
  return { speed: seconds > 0.3 ? Math.round((counted * 8) / seconds / 1e6) : null, why };
}

async function measure() {
  const [names, site] = [await findNames(), await openSite()];
  const speed = await download();
  say(`  поиск адреса сайта: ${inMs(names)}`);
  say(`  открыть соединение с сайтом: ${inMs(site)}`);
  say(`  загрузка: ${speed}`);
  return { names: names.length ? middle(names) : null };
}

/** Ждёт состояния, спрашивая службу без пауз: обычные 0,3 с здесь исказили бы замер. */
async function timeTo(done, limit) {
  const begun = Date.now();
  while (Date.now() - begun < limit) {
    const now = await status().catch(() => null);
    if (now && done(now)) return { ms: Date.now() - begun, now };
    await sleep(15);
  }
  return { ms: null, now: null };
}

/** Включает VPN. Ответ — миллисекунды до «Защищено» или `null`. */
async function turnOn(id, config) {
  const begun = Date.now();
  if ((await ask({ cmd: 'connect', server: id, config })).type !== 'ok') return null;
  const { now } = await timeTo((s) => s.state === 'on' || (s.state === 'off' && s.error), 30000);
  return now?.state === 'on' ? Date.now() - begun : null;
}

/** Выключает VPN. Ответ — миллисекунды, пока интернет не заработал напрямую. */
async function turnOff() {
  const begun = Date.now();
  await ask({ cmd: 'disconnect' });
  while (Date.now() - begun < 15000) {
    if (!adapterExists() && await works()) return Date.now() - begun;
    await sleep(15);
  }
  return null;
}

async function testSpeed(sub) {
  say('\nБез VPN');
  await measure();

  const places = [['Лучшая локация', 'best', sub.balancer], ['Обычный сервер', 's1', sub.vless ?? sub.hysteria]].filter(([, , config]) => config);
  for (const [title, id, config] of places) {
    say(`\n${title}: пять включений и выключений`);
    const [on, off] = [[], []];
    for (let i = 0; i < 5; i++) {
      on.push(await turnOn(id, config));
      if (on.at(-1) === null && (await status()).error === 'other_vpn') throw new Error('включён другой VPN. Выключите его (полностью выйти из него) и запустите проверку снова');
      await sleep(500);
      off.push(await turnOff());
      await sleep(500);
    }
    say(`  включение, с: ${on.map(inSeconds).join('  ')}`);
    say(`  выключение, с: ${off.map(inSeconds).join('  ')}`);
    check('включается каждый раз', on.every((ms) => ms !== null));
    check('после выключения интернет возвращается', off.every((ms) => ms !== null));
  }

  for (const [title, id, config] of places) {
    say(`\n${title}: работа через VPN`);
    if (await turnOn(id, config) === null) { check('подключение', false); continue; }
    // Первые секунды балансер ещё узнаёт, какие серверы живы.
    await sleep(3000);
    const before = await measure();
    await turnOff();
    // Опыт, а не настройка: приложение балансеры не меняет, это делает владелец в панели.
    const lonely = lonelyFallback(config);
    if (!lonely) continue;
    say('  Запасной сервер балансера получает первые соединения, и поиск адресов остаётся на нём.');
    say('  То же самое, если запасным назначить основной сервер:');
    const changed = structuredClone(config);
    for (const balancer of changed.routing.balancers) {
      const found = lonely.find((item) => item.balancer === balancer.tag);
      if (found) balancer.fallbackTag = found.better;
    }
    if (await turnOn(id, changed) === null) { say('  не подключились'); continue; }
    await sleep(3000);
    const after = await measure();
    await turnOff();
    if (before.names !== null && after.names !== null) say(`  Поиск адреса: было ${before.names} мс, стало бы ${after.names} мс`);
  }
}

function serviceDir() {
  const exe = /^"?([^"]+?abs-service\.exe)/i.exec(serviceInfo()?.PathName ?? '')?.[1];
  return exe ? path.dirname(exe) : null;
}

function serviceLog() {
  const dir = serviceDir();
  const file = dir ? path.join(dir, 'logs', 'service.log') : '';
  if (!file || !fs.existsSync(file)) return ['(журнала службы нет)'];
  return fs.readFileSync(file, 'utf8').trim().split('\n').slice(process.argv[2] === 'speed' ? -160 : -80);
}

async function main() {
  say(`Живая проверка ${NAMES.display}, ${new Date().toLocaleString('ru-RU')}`);
  say(`Если интернет пропадёт: ${RESCUE}`);
  say('Не помогло — перезагрузите компьютер: блокировка исчезнет.');
  if (!isAdmin()) throw new Error('нужен PowerShell «от имени администратора»: правой кнопкой по «Пуск» → «Терминал (Администратор)»');

  // Открытое приложение само возвращает VPN после сбоев и спутало бы проверку.
  const running = spawnSync('tasklist.exe', ['/FI', 'IMAGENAME eq abs-vpn.exe', '/FO', 'CSV', '/NH'], { windowsHide: true }).stdout.toString('latin1');
  if (/"abs-vpn\.exe"/i.test(running)) throw new Error(`закройте ${NAMES.display}: значок в трее → «Выход»`);

  say('\nПодготовка');
  if (!servicePid()) throw new Error(`служба ${NAMES.service} не запущена. Установите тестовую сборку из release/`);
  const version = await ask({ cmd: 'version' });
  say(`  служба ${version.service}, ядро Xray ${version.xray}`);
  const start = await status();
  if (start.state !== 'off' || start.blocked) { say('  VPN был включён: отключаю'); await disconnect(); }
  if (start.blocked !== undefined) await killSwitch(false);
  // Служба помнит выбор приложений: остальным проверкам нужно, чтобы через VPN шли все.
  try { await chooseApps('except', []); } catch (error) { if (process.argv[2] === 'apps') throw error; }
  const sub = loadSubscription();
  say(`  серверов в подписке: ${sub.count}`);
  const base = { ip: await externalIp(), resolver: resolverSeen(), other: otherRecords(), localDns: localDnsServers(), ipv6: await ipv6Works() };
  if (!base.ip) throw new Error('без VPN не удалось узнать внешний адрес: проверьте, что интернет работает');
  say(`  интернет без VPN работает; IPv6 в сети: ${base.ipv6 ? 'есть' : 'нет'}`);

  if ([undefined, 'net', 'kill'].includes(process.argv[2])) await settle();

  // node scripts/live-test.mjs balancer [имя локации] — только проверка балансера.
  if (process.argv[2] === 'balancer') {
    const name = process.argv.slice(3).join(' ').trim();
    const config = name ? sub.byName(name) : sub.balancer;
    if (!config) throw new Error(name ? `локации «${name}» нет в сохранённой подписке. Откройте приложение, обновите подписку и закройте его через «Выход» в трее` : 'в подписке нет локации с балансером');
    const count = sub.proxies(config).length;
    if (!config.routing?.balancers?.length || count < 2) throw new Error(`у «${name || 'Лучшая локация'}» нет балансера на несколько серверов (серверов за строкой: ${count})`);
    say(`  «${name || 'Лучшая локация'}»: серверов за строкой ${count}, стратегия ${config.routing.balancers[0].strategy?.type ?? 'random'}`);
    await testBalancer(config, base, name || undefined);
    await disconnect();
    return;
  }

  // node scripts/live-test.mjs speed — только скорость.
  if (process.argv[2] === 'speed') {
    await testSpeed(sub);
    say('\nВ конце');
    check('интернет работает как до проверки', (await externalIp()) === base.ip);
    return;
  }

  // node scripts/live-test.mjs apps — только «Приложения».
  if (process.argv[2] === 'apps') {
    await testApps(sub, base);
    say('\nВ конце');
    check('интернет работает как до проверки', (await externalIp()) === base.ip);
    return;
  }

  // node scripts/live-test.mjs sites — только «Сайты» и свои локации.
  if (process.argv[2] === 'sites') {
    await testSites(sub, base);
    say('\nВ конце');
    check('интернет работает как до проверки', (await externalIp()) === base.ip);
    return;
  }

  // node scripts/live-test.mjs outage [only|except] — только обрыв сервера с выбором программ.
  if (process.argv[2] === 'outage') {
    const mode = process.argv[3];
    if (mode && !['only', 'except'].includes(mode)) throw new Error('после outage можно написать only или except');
    await testOutages(sub, base, mode ? [mode] : ['except', 'only']);
    say('\nВ конце');
    check('интернет работает как до проверки', (await externalIp()) === base.ip);
    return;
  }

  // node scripts/live-test.mjs kill — старые соединения, гибель ядра и службы много раз подряд.
  if (process.argv[2] === 'kill') {
    const config = sub.balancer ?? sub.vless ?? sub.hysteria;
    await testOldConnections(config, realAdapter());
    await testTails(config, realAdapter());
    await testKills(config, base, realAdapter());
    say('\nВ конце');
    check('интернет работает как до проверки', (await externalIp()) === base.ip);
    return;
  }

  // node scripts/live-test.mjs net — только Kill Switch и устойчивость.
  // node scripts/live-test.mjs old — только соединения, открытые до VPN.
  if (['net', 'old'].includes(process.argv[2])) {
    await testNetwork(sub, base, process.argv[2]);
    await disconnect();
    say('\nВ конце');
    check('интернет работает как до проверки', (await externalIp()) === base.ip);
    return;
  }

  const plan = [
    ['VLESS', 's1', sub.vless],
    ['Hysteria 2', 's2', sub.hysteria],
    ['Локация с балансером', 'best', sub.balancer],
  ];
  let any = false;
  for (const [title, id, config] of plan) {
    if (!config) { say(`\n${title}`); check('такой сервер есть в подписке', null, 'нет, пропущено'); continue; }
    const kinds = [...new Set(sub.proxies(config).map((o) => PROTOCOLS[o.protocol] ?? o.protocol))].join(', ');
    const ok = await testServer(`${title} (${kinds}, серверов за строкой: ${sub.proxies(config).length})`, id, config, base);
    any ||= ok;
    if (!ok && (await status()).error === 'other_vpn') throw new Error('включён другой VPN. Выключите его (полностью выйти из него) и запустите проверку снова');
  }
  const main = sub.balancer ?? sub.vless ?? sub.hysteria;
  if (any && sub.balancer) await testBalancer(sub.balancer, base);
  if (any && main) await testRecovery(main, base);
  if (any) await testNetwork(sub, base);
  if (any) await testApps(sub, base);
  if (any) await testSites(sub, base);

  await disconnect();
  say('\nВ конце');
  check('VPN выключен, адаптера нет', (await status()).state === 'off' && !adapterExists());
  check('интернет работает как до проверки', (await externalIp()) === base.ip);
}

// Прервали на полпути (Ctrl+C, закрыли окно): возвращаем адаптер и снимаем блокировку.
for (const signal of ['SIGINT', 'SIGBREAK', 'SIGHUP']) {
  process.on(signal, () => {
    console.log('\nПрервано. Возвращаю сеть…');
    rescue(true);
    process.exit(130);
  });
}

try {
  await main();
} catch (error) {
  say(`\n✖ Проверка остановлена: ${error.message}`);
  results.push({ name: 'проверка дошла до конца', ok: false });
  try { await disconnect(); } catch { /* службы нет */ }
}
if (isAdmin() && rescue()) check('в конце правил Kill Switch не осталось', false, 'остались, сняты командой из начала отчёта');
const failed = results.filter((r) => r.ok === false).length;
const skipped = results.filter((r) => r.ok === null).length;
say(`\nИтог: пройдено ${results.filter((r) => r.ok === true).length}, не пройдено ${failed}, пропущено ${skipped}`);
lines.push('', 'Журнал службы (последние строки, без адресов и ключей):', ...serviceLog());
fs.mkdirSync(path.join(root, 'release'), { recursive: true });
const report = path.join(root, 'release', process.argv[2] === 'speed' ? 'speed-report.txt' : 'live-test-report.txt');
fs.writeFileSync(report, lines.join('\n') + '\n');
console.log(`\nОтчёт: ${report}`);
process.exit(failed ? 1 : 0);
