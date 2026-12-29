// Работа с подпиской (массив конфигов Xray JSON из Remnawave). Всё локально, в сеть ничего не уходит.
//   node scripts/sub.mjs check private/sub.json
//       что увидит приложение: секции, метки, протоколы, проблемы с геобазами
//   node scripts/sub.mjs test private/sub.json
//       готовит каждый конфиг так, как это сделает приложение, и проверяет его настоящим Xray
//   node scripts/sub.mjs prepare samples/subscription.json 0 [windows|android]
//       показывает готовый конфиг для запуска (только для samples: в нём ключи)
//   node scripts/sub.mjs prepare-all samples/subscription.json [windows|android]
//       все готовые конфиги одним JSON: с ним сверяются тесты Rust (только для samples)
//   node scripts/sub.mjs anonymize private/sub.json samples/my.json
//       копия без ключей, паролей и адресов: такую можно класть в репозиторий
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { categories } from './lib-geo.mjs';

const ROOT = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const app = JSON.parse(fs.readFileSync(path.join(ROOT, 'config/app.json'), 'utf8'));
const PROTOCOLS = { vless: 'VLESS', hysteria: 'Hysteria 2', trojan: 'Trojan', shadowsocks: 'Shadowsocks', vmess: 'VMess' };
// direct и block — вторые имена freedom и blackhole в Xray
const SERVICE = new Set(['freedom', 'direct', 'blackhole', 'block', 'dns', 'loopback']);
const VS = /️/g;

function load(file) {
  const data = JSON.parse(fs.readFileSync(file, 'utf8').replace(/^﻿/, ''));
  if (!Array.isArray(data)) throw new Error('ожидался массив конфигов. Похоже, панель отдала не XRAY_JSON');
  return data;
}

/** Протокол так, как его поймёт Xray: без учёта регистра. Не латиница или пусто — не протокол. */
const protocolOf = (o) => (typeof o?.protocol === 'string' && /^[\0-\x7f]+$/.test(o.protocol) ? o.protocol.toLowerCase() : null);
const proxies = (cfg) => (cfg.outbounds ?? []).filter((o) => { const p = protocolOf(o); return p !== null && !SERVICE.has(p); });
function address(outbound) {
  const s = outbound.settings ?? {};
  return s.vnext?.[0]?.address ?? s.servers?.[0]?.address ?? s.address ?? '';
}

/** Разбор remarks: эталон для парсера приложения, правила в docs/subscription.md */
export function parseRemark(remark) {
  const raw = remark.replace(/\s*\^~\d+~\^$/, '').trim();
  const plain = raw.replace(VS, '');
  const header = /^⬇\s*(.+?)\s*⬇$/u.exec(plain);
  if (header) return { type: 'section', title: header[1] };

  let rest = plain, country = null;
  const flag = /[\u{1F1E6}-\u{1F1FF}]{2}/u.exec(rest);
  if (flag) {
    country = [...flag[0]].map((c) => String.fromCharCode(c.codePointAt(0) - 0x1f1e6 + 65)).join('');
    rest = rest.replace(flag[0], '');
  }
  const markers = [];
  for (const marker of app.markers) {
    for (const emoji of marker.emoji) {
      const e = emoji.replace(VS, '');
      if (rest.includes(e)) { if (!markers.includes(marker.id)) markers.push(marker.id); rest = rest.replaceAll(e, ''); }
    }
  }
  const unknown = rest.match(/\p{Extended_Pictographic}(?:‍\p{Extended_Pictographic})*/gu) ?? [];
  for (const u of unknown) rest = rest.replace(u, '');
  return { type: 'server', country, title: rest.replace(/\s+/g, ' ').trim(), markers, unknown };
}

const isPlaceholder = (cfg) => { const list = proxies(cfg); return list.length > 0 && list.every((o) => address(o) === '0.0.0.0'); };

const GEO_DIR = path.join(ROOT, 'core/geo');
let geoCache;
function geoHave() {
  return (geoCache ??= { geoip: categories(path.join(GEO_DIR, 'geoip.dat')), geosite: categories(path.join(GEO_DIR, 'geosite.dat')) });
}
/** Категория в том виде, в каком её примет ядро, или null, если её нет ни в базе, ни в заменах */
function fixGeo(value) {
  const m = /^(geoip|geosite):(!?)([^@]+)(@.*)?$/i.exec(value);
  if (!m) return value;
  const ok = (kind, name) => geoHave()[kind].has(name);
  const kind = m[1].toLowerCase(), name = m[3].toLowerCase();
  if (ok(kind, name)) return value;
  const alias = app.geoAliases[`${kind}:${name}`]?.split(':')[1];
  return alias && ok(kind, alias) ? `${kind}:${m[2]}${alias}` : null;
}

const DROP = ['remarks', 'meta', 'inbounds', 'api', 'metrics', 'stats', 'log', 'env', 'geodata', 'reverse', 'version'];
const TUN = {
  windows: { name: 'ABS VPN', desc: 'ABS VPN', mtu: 1500, gateway: ['172.19.0.1/30'], dns: ['1.1.1.1'], autoSystemRoutingTable: ['0.0.0.0/0'], autoOutboundsInterface: 'auto', autoSystemWfpBlockLeak: ['dns', 'misconfigtun'] },
  android: { name: 'abs', mtu: 1500 },
};

/** Сервер из старого вида (settings.vnext, settings.servers) в новый, где адрес и ключ прямо в settings:
 *  Xray с 26.12.22 старый не принимает. Непонятные записи не трогаем, от них откажется само ядро. */
function flattenServer(o) {
  const p = protocolOf(o);
  const key = ['vless', 'vmess'].includes(p) ? 'vnext' : ['trojan', 'shadowsocks', 'socks', 'http'].includes(p) ? 'servers' : null;
  const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
  const s = o?.settings;
  if (!key || !isObject(s)) return;
  if (s.address != null) { delete s[key]; return; }
  if (!Array.isArray(s[key]) || s[key].length !== 1 || !isObject(s[key][0])) return;
  const { users, ...server } = s[key][0];
  const one = Array.isArray(users) && users.length === 1 && isObject(users[0]);
  const none = key === 'servers' && (users == null || (Array.isArray(users) && users.length === 0));
  if (!one && !none) return;
  delete s[key];
  Object.assign(s, server, one ? users[0] : {});
}

/** Какие списки из config/app.json → routing действуют для сервера с таким названием. */
export function profileOf(remark) {
  const { title, markers = [] } = parseRemark(remark);
  const words = title.toLowerCase().split(/[^\p{L}\p{N}]+/u);
  return app.routing.find((p) => (!p.word || words.includes(p.word.toLowerCase())) && (!p.marker || markers.includes(p.marker)));
}

const PLAIN = ['type', 'network', 'inboundTag', 'outboundTag', 'balancerTag', 'ruleTag', 'domainMatcher'];

/** Правила для сайтов из config/app.json вместо правил панели: эталон для приложения, docs/core.md, «Правила для сайтов».
 *  DNS — тоже оттуда («DNS» там же), от панели в нём остаются hosts и tag. Серверы и балансеры не меняются. Результат идёт в prepare. */
export function route(source) {
  const cfg = structuredClone(source), servers = proxies(cfg);
  const lists = profileOf(cfg.remarks ?? '');
  const all = (rule) => Object.keys(rule).every((key) => PLAIN.includes(key)) && (rule.network == null || ['tcp', 'udp'].every((n) => rule.network.includes(n)));
  const last = (cfg.routing?.rules ?? []).findLast((rule) => all(rule) && (rule.balancerTag || servers.some((o) => o.tag && o.tag === rule.outboundTag)));
  const server = servers.find((o) => o.tag)?.tag;
  const vpn = last?.balancerTag ? { balancerTag: last.balancerTag } : last ? { outboundTag: last.outboundTag } : server ? { outboundTag: server } : null;
  if (!lists || !vpn) return cfg;

  // Выходы панели, если они простые; иначе свои.
  const exit = (tag, protocols, own) => {
    if (cfg.outbounds.some((o) => o.tag === tag && protocols.includes(protocolOf(o)) && !o.proxySettings && !o.streamSettings?.sockopt?.dialerProxy)) return { outboundTag: tag };
    cfg.outbounds.push(own);
    return { outboundTag: own.tag };
  };
  const direct = exit('direct', ['freedom', 'direct'], { tag: 'abs-route-direct', protocol: 'freedom', settings: { domainStrategy: 'UseIPv4' } });
  const block = exit('block', ['blackhole', 'block'], { tag: 'abs-route-block', protocol: 'blackhole' });
  // Каждой категории — своё правило: пропадёт она из геобаз, подготовка уберёт только его.
  const each = (sites, ips) => [...sites.map((s) => ({ domain: [s] })), ...ips.map((s) => ({ ip: [s] }))];
  const rules = [
    ...(lists.blockTorrents ? [{ protocol: ['bittorrent'], ...block }] : []),
    ...each(lists.blockSites, lists.blockIp).map((c) => ({ ...c, ...block })),
    { protocol: ['quic'], ...block },
    ...each(lists.proxySites, lists.proxyIp).map((c) => ({ ...c, ...vpn })),
    ...each(lists.directSites, lists.directIp).map((c) => ({ ...c, ...direct })),
    { network: 'tcp,udp', ...vpn },
  ].map((rule) => ({ type: 'field', ...rule }));
  // Адрес сайта нужен правилам по IP. Без routeOnly ядро оставляет только имя и спрашивает адрес у раздела dns.
  const sniffing = (cfg.inbounds ?? []).find((i) => i.sniffing?.enabled)?.sniffing ?? { routeOnly: true };
  cfg.routing = { ...cfg.routing, rules, domainStrategy: sniffing.routeOnly === true ? 'AsIs' : 'IPOnDemand' };
  const { hosts, tag } = cfg.dns ?? {};
  cfg.dns = { ...structuredClone(app.dns), ...(hosts !== undefined && { hosts }), ...(tag !== undefined && { tag }) };
  return cfg;
}

/** Подготовка конфига: эталон для приложения, правила в docs/core.md.
 *  Балансеры остаются такими, какими их прислала панель, правила и DNS — какими их дала route. */
export function prepare(source, platform = 'windows', inbound = null) {
  const cfg = structuredClone(source), notes = [];
  const oldInbounds = cfg.inbounds ?? [];
  for (const key of DROP) delete cfg[key];
  if (Array.isArray(cfg.outbounds)) cfg.outbounds.forEach(flattenServer);

  // Свой вход вместо входов подписки. Сниффинг берём из подписки: от него зависит работа правил по доменам.
  const sniffing = oldInbounds.find((i) => i.sniffing?.enabled)?.sniffing ?? { enabled: true, destOverride: ['http', 'tls', 'quic'], routeOnly: true };
  const entry = inbound ?? { tag: 'abs-tun', port: 0, protocol: 'tun', settings: TUN[platform] };
  const oldTags = new Set(oldInbounds.map((i) => i.tag).filter(Boolean));
  // Запросы самого DNS-модуля тоже идут по правилам, но без inboundTag. Если правило с балансером привязано к входу,
  // они ушли бы в первый outbound мимо балансера: упал он, и пропал весь DNS. Поэтому даём им метку и добавляем в такие правила.
  const entryTags = [entry.tag];
  if (cfg.dns?.servers?.length) { cfg.dns.tag ??= 'abs-dns-out'; entryTags.push(cfg.dns.tag); }
  // Свой outbound dns добавляем, только если в подписке его нет (см. ниже). Запросы, которые он
  // отправляет дальше сам (SRV, TXT, MX…), возвращаются в маршрутизацию с меткой abs-dns-loop.
  const ownDns = (cfg.outbounds ?? []).some((o) => protocolOf(o) === 'dns');
  if (cfg.dns?.servers?.length && !ownDns) entryTags.push('abs-dns-loop');

  const rules = [];
  for (const rule of cfg.routing?.rules ?? []) {
    let drop = null;
    for (const field of ['domain', 'domains', 'ip', 'source', 'sourceIP']) {
      if (!Array.isArray(rule[field])) continue;
      rule[field] = rule[field].map((v) => { const f = fixGeo(v); if (f === null) drop = v; else if (f !== v) notes.push(`${v} → ${f}`); return f; });
    }
    if (drop) { notes.push(`правило с ${drop} убрано`); continue; }
    // webhook отправляет адрес каждого посещённого сайта на чужой сервер. Само правило остаётся.
    for (const key of Object.keys(rule)) if (key.toLowerCase() === 'webhook') { delete rule[key]; notes.push('webhook убран из правил'); }
    if (Array.isArray(rule.inboundTag) && rule.inboundTag.some((t) => oldTags.has(t))) {
      rule.inboundTag = [...new Set(rule.inboundTag.flatMap((t) => (oldTags.has(t) ? entryTags : [t])))];
    }
    rules.push(rule);
  }
  if (cfg.routing) cfg.routing.rules = rules;

  if (Array.isArray(cfg.dns?.servers)) {
    cfg.dns.servers = cfg.dns.servers.filter((server) => {
      for (const field of ['domains', 'expectIPs', 'expectedIPs', 'unexpectedIPs']) {
        if (!Array.isArray(server[field])) continue;
        const fixed = server[field].map(fixGeo);
        if (fixed.includes(null)) { notes.push(`DNS-сервер с ${server[field][fixed.indexOf(null)]} убран`); return false; }
        server[field] = fixed;
      }
      return true;
    });
  }

  // DNS приложений: запросы адресов (A, AAAA) отвечает раздел dns из подписки. Остальные (SRV, TXT, MX…)
  // модуль dns не умеет: outbound отправляет их туда, куда их послала программа, но через loopback —
  // то есть по той же маршрутизации, что и весь трафик, через VPN. Без этого они остаются без ответа.
  // Если в подписке это уже настроено, не вмешиваемся.
  if (cfg.dns?.servers?.length && !ownDns) {
    cfg.outbounds.push(
      {
        tag: 'abs-dns',
        protocol: 'dns',
        settings: { rules: [{ qType: '1,28', action: 'hijack' }, { action: 'direct' }] },
        streamSettings: { sockopt: { dialerProxy: 'abs-dns-loop' } },
      },
      { tag: 'abs-dns-loop', protocol: 'loopback', settings: { inboundTag: 'abs-dns-loop' } },
    );
    cfg.routing ??= {};
    cfg.routing.rules = [{ type: 'field', inboundTag: [entry.tag], port: '53', outboundTag: 'abs-dns' }, ...(cfg.routing.rules ?? [])];
  }
  // Журнал посещённых адресов (access) выключен: его не должно быть нигде. На Android ядро пишет
  // в общий журнал системы, а в предупреждениях Xray бывают адреса серверов: там журнал выключен совсем.
  const android = platform === 'android' && !inbound;
  // DNS туннеля на Android — выдуманный адрес 172.19.0.2 (настоящий Android опрашивал бы по шифрованному
  // DNS в обход раздела dns), поэтому запросы, кроме A и AAAA, abs-dns отправляет на настоящий сервер.
  if (android) {
    for (const o of cfg.outbounds ?? []) if (o.tag === 'abs-dns') Object.assign(o.settings, { address: '1.1.1.1', port: 53 });
    // Android сам пробует на адресе DNS туннеля шифрованный DNS (порт 853): гасим пробу сразу.
    if (Array.isArray(cfg.outbounds)) cfg.outbounds.push({ tag: 'abs-block', protocol: 'blackhole' });
    if (typeof cfg.routing !== 'object' || cfg.routing === null || Array.isArray(cfg.routing)) cfg.routing = {};
    const old = Array.isArray(cfg.routing.rules) ? cfg.routing.rules : [];
    cfg.routing.rules = [{ type: 'field', inboundTag: ['abs-tun'], ip: ['172.19.0.2'], port: '853', outboundTag: 'abs-block' }, ...old];
  }
  const loglevel = android ? 'none' : 'warning';
  return { config: { log: { loglevel, access: 'none' }, inbounds: [{ ...entry, sniffing }], ...cfg }, notes: [...new Set(notes)] };
}

function xrayBinary() {
  const file = process.env.XRAY_BIN ?? path.join(ROOT, 'core/bin/windows/xray.exe');
  if (!fs.existsSync(file)) throw new Error('нет ядра. Сначала: node scripts/fetch.mjs');
  return file;
}

function test(file) {
  const bin = xrayBinary();
  let ok = 0, bad = 0;
  const seen = new Set();
  for (const cfg of load(file)) {
    const r = parseRemark(cfg.remarks ?? '');
    if (r.type === 'section' || isPlaceholder(cfg)) continue;
    const { config, notes } = prepare(route(cfg));
    notes.forEach((n) => seen.add(n));
    // Конфиг передаём через stdin, чтобы ключи не попали на диск
    const run = spawnSync(bin, ['run', '-test', '-c', 'stdin:'], { input: JSON.stringify(config), env: { ...process.env, XRAY_LOCATION_ASSET: GEO_DIR }, encoding: 'utf8' });
    if (run.error) throw run.error;
    if (run.status === 0) { ok++; continue; }
    bad++;
    const last = (run.stdout + run.stderr).trim().split('\n').pop().replace(/[0-9a-f-]{36}|[\w-]{32,}/gi, '***');
    console.log(`✗ ${r.title}: ${last}`);
  }
  console.log(`Xray принял конфигов: ${ok}${bad ? `, отклонил: ${bad}` : ''}`);
  if (seen.size) console.log('Что пришлось поправить из-за геобаз:\n- ' + [...seen].join('\n- '));
  if (bad) process.exitCode = 1;
}

function geoRefs(cfg) {
  const refs = new Set();
  const walk = (v) => {
    if (typeof v === 'string') { if (/^geo(ip|site):/i.test(v)) refs.add(v.toLowerCase().replace(/^(geoip|geosite):!/, '$1:')); }
    else if (Array.isArray(v)) v.forEach(walk);
    else if (v && typeof v === 'object') Object.values(v).forEach(walk);
  };
  walk(cfg.routing); walk(cfg.dns);
  return refs;
}

/**
 * Балансеры, у которых запасной сервер (`fallbackTag`) стоит отдельно от остальных. Сразу после
 * включения VPN замеров ещё нет, и первые соединения идут через него. Сайты потом уходят на основной
 * сервер, а поиск адресов держит одно соединение и остаётся на запасном: каждый новый сайт
 * открывается с его задержкой (проверено на Xray 26.12.22, docs/core.md, «Запасной сервер и поиск адресов»).
 *
 * `better` — сервер, который балансер выбирает первым: с ним в `fallbackTag` этого не происходит.
 * `null` — таких балансеров нет.
 */
export function lonelyFallback(cfg) {
  const tags = (cfg.outbounds ?? []).map((o) => o.tag ?? '');
  const found = [];
  for (const { tag, selector = [], strategy = {}, fallbackTag } of cfg.routing?.balancers ?? []) {
    if (!fallbackTag || !['leastload', 'leastping'].includes((strategy.type ?? '').toLowerCase())) continue;
    const list = tags.filter((name) => selector.some((start) => name.startsWith(start)));
    const costs = strategy.settings?.costs ?? [];
    // Шаблоны ядро читает по правилам Go: чего JavaScript не поймёт, то пропускаем.
    const fits = (c, name) => {
      try { return c.regexp ? new RegExp(c.match).test(name) : name.includes(c.match); } catch { return false; }
    };
    const cost = (name) => Number(costs.find((c) => fits(c, name))?.value ?? 1);
    const better = [...list].sort((a, b) => cost(a) - cost(b))[0];
    if (better && !list.includes(fallbackTag)) found.push({ balancer: tag, fallback: fallbackTag, better });
  }
  return found.length ? found : null;
}

function check(file) {
  const subs = load(file);
  let section = app.defaultSection.ru, servers = 0;
  const unknown = new Set(), refs = new Map(), noFlag = [], slow = [];
  const isBest = (cfg) => { const r = parseRemark(cfg.remarks ?? ''); return r.type === 'server' && new RegExp(app.bestLocation.match, 'iu').test(r.title); };
  const real = subs.filter((c) => parseRemark(c.remarks ?? '').type === 'server' && !isPlaceholder(c));
  const best = real.find(isBest);
  if (real.length) console.log(`\nАВТОМАТИЧЕСКИ\n  ⚡  ${app.bestLocation.ru}${best ? '' : `   (хоста с таким названием нет, берём первый сервер: ${parseRemark(real[0].remarks).title})`}`);
  console.log(`\n${section.toUpperCase()}`);
  // Секции, которых в панели нет (config/app.json → subsections): печатаем после своей секции.
  let here = null, parts = new Map();
  const flush = () => {
    for (const [part, lines] of parts) console.log(`\n${part.ru.toUpperCase()}\n${lines.join('\n')}`);
    parts = new Map();
  };
  for (const cfg of subs) {
    const r = parseRemark(cfg.remarks ?? '');
    if (r.type === 'section') {
      flush();
      const known = app.sections.find((s) => new RegExp(s.match, 'iu').test(r.title));
      section = known?.ru ?? r.title;
      here = known?.id ?? null;
      console.log(`\n${section.toUpperCase()}${known ? '' : '   (нет в config/app.json: покажем как есть)'}`);
      continue;
    }
    if (isPlaceholder(cfg)) { console.log(`  [сообщение панели] ${cfg.remarks}`); continue; }
    servers++;
    for (const ref of geoRefs(route(cfg))) refs.set(ref, (refs.get(ref) ?? 0) + 1);
    for (const item of lonelyFallback(cfg) ?? []) slow.push(`${r.title}: сейчас "fallbackTag": "${item.fallback}", лучше "${item.better}"`);
    if (cfg === best) continue;
    const list = proxies(cfg);
    const kinds = [...new Set(list.map((o) => PROTOCOLS[o.protocol] ?? o.protocol))].join(', ');
    const balancer = cfg.routing?.balancers?.length ? ` · балансер, серверов: ${list.length}` : '';
    const part = app.subsections.find((s) => s.from === here && new RegExp(s.match, 'iu').exec(r.title)?.index === 0);
    const title = (part && r.title.replace(new RegExp(part.match, 'iu'), '').trim()) || r.title;
    const line = `  ${r.country ?? '--'}  ${title}${r.markers.length ? '  [' + r.markers.join(', ') + ']' : ''}  · ${kinds}${balancer}`;
    if (part) parts.set(part, [...(parts.get(part) ?? []), line]);
    else console.log(line);
    if (!r.country) noFlag.push(r.title);
    r.unknown.forEach((u) => unknown.add(u));
  }
  flush();
  console.log(`\nСерверов: ${servers}`);

  const problems = [];
  if (unknown.size) problems.push(`Неизвестные метки: ${[...unknown].join(' ')}. Добавьте их в config/app.json → markers, иначе приложение их скроет.`);
  if (noFlag.length) problems.push(`Без флага: ${noFlag.join(', ')}`);
  if (slow.length) problems.push(`Поиск адресов сайтов идёт через запасной сервер балансера, а не через основной. Что поменять в панели:\n    ${slow.join('\n    ')}`);
  if (!fs.existsSync(path.join(GEO_DIR, 'geoip.dat'))) problems.push('Геобазы не скачаны: node scripts/fetch.mjs geo');
  else {
    for (const [ref, count] of refs) {
      const fixed = fixGeo(ref);
      if (fixed === ref) continue;
      problems.push(fixed
        ? `${ref} нет в RoscomVPN (серверов: ${count}): приложение заменит на ${fixed}`
        : `${ref} нет в RoscomVPN (серверов: ${count}): правило с этой категорией будет отброшено целиком. Поправьте config/app.json → routing и dns или добавьте замену в config/app.json → geoAliases.`);
    }
  }
  console.log(problems.length ? '\nНа что обратить внимание:\n- ' + problems.join('\n- ') : '\nПроблем не найдено.');
}

function anonymize(file, target) {
  if (!target) throw new Error('укажите, куда сохранить: samples/my.json');
  const map = new Map();
  const fake = (value, kind, make) => {
    const key = kind + '|' + value;
    if (!map.has(key)) map.set(key, make([...map.keys()].filter((k) => k.startsWith(kind + '|')).length + 1));
    return map.get(key);
  };
  const host = (v) => {
    if (v === '' || v === '0.0.0.0' || /^127\./.test(v)) return v;
    return /^[\d.]+$/.test(v) || v.includes(':') ? fake(v, 'host', (n) => `192.0.2.${n % 254 + 1}`) : fake(v, 'host', (n) => `s${n}.example.com`);
  };
  const b64 = (v) => fake(v, 'key', (n) => createHash('sha256').update('abs' + n).digest('base64url'));
  const hex = (v) => fake(v, 'hex', (n) => createHash('sha256').update('sid' + n).digest('hex').slice(0, v.length));
  const uuid = (v) => fake(v, 'id', (n) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`);
  const RULES = {
    address: host, serverName: host, host, authority: host, Host: host, verifyPeerCertByName: host,
    id: uuid, password: uuid, auth: uuid, email: () => 'user@example.com', user: uuid, pass: uuid, seed: uuid,
    publicKey: b64, privateKey: b64, secretKey: b64, mldsa65Verify: () => undefined, pinnedPeerCertSha256: () => undefined, echConfigList: () => undefined,
    shortId: (v) => (v ? hex(v) : v), spiderX: () => '/', path: (v) => (v === '/' ? v : fake(v, 'path', (n) => `/p${n}`)), serviceName: (v) => fake(v, 'path', (n) => `p${n}`),
  };
  const walk = (value, key) => {
    if (Array.isArray(value)) return value.map((v) => walk(v, key));
    if (value && typeof value === 'object') {
      const out = {};
      for (const [k, v] of Object.entries(value)) { const next = walk(v, k); if (next !== undefined) out[k] = next; }
      return out;
    }
    return typeof value === 'string' && RULES[key] ? RULES[key](value) : value;
  };
  // encryption у VLESS может содержать ключ: "mlkem768x25519plus..."
  const clean = load(file).map((cfg) => {
    const out = { ...cfg, outbounds: (cfg.outbounds ?? []).map((o) => (SERVICE.has(o.protocol) ? o : walk(o, ''))) };
    for (const o of out.outbounds) if (o.settings?.encryption && o.settings.encryption !== 'none') o.settings.encryption = 'none';
    for (const o of out.outbounds) for (const v of o.settings?.vnext ?? []) for (const u of v.users ?? []) if (u.encryption && u.encryption !== 'none') u.encryption = 'none';
    return out;
  });
  // Контроль: ни одно заменённое значение не должно остаться в файле (в правилах, DNS, названиях)
  let text = JSON.stringify(clean, null, 1);
  for (const [key, value] of map) {
    const original = key.slice(key.indexOf('|') + 1);
    if (original.length >= 6 && original !== value) text = text.replaceAll(original, value);
  }
  const left = text.match(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi)?.filter((u) => !u.startsWith('00000000-0000-4000-8000-')) ?? [];
  if (left.length) throw new Error('в файле остались похожие на ключ значения, файл не записан');
  JSON.parse(text);
  fs.writeFileSync(target, text + '\n');
  const ips = [...new Set(text.match(/\b(?:\d{1,3}\.){3}\d{1,3}\b/g) ?? [])].filter((ip) => !/^(192\.0\.2|127|0|10|192\.168|172\.(1[6-9]|2\d|3[01]))\./.test(ip));
  const names = [...new Set(text.match(/\b(?:[a-z0-9-]+\.)+[a-z]{2,}\b/gi) ?? [])].filter((d) => !d.endsWith('example.com') && !/\.dat$/.test(d));
  console.log(`Готово: ${target}. Заменено значений: ${map.size}.`);
  if (ips.length + names.length) console.log('Проверьте глазами, это осталось в правилах и DNS: ' + [...ips, ...names].join(', '));
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [cmd, file, target] = process.argv.slice(2);
  try {
    if (cmd === 'check' && file) check(file);
    else if (cmd === 'test' && file) test(file);
    else if (cmd === 'prepare' && file) console.log(JSON.stringify(prepare(route(load(file)[Number(target ?? 0)]), process.argv[5]).config, null, 1));
    else if (cmd === 'prepare-all' && file) console.log(JSON.stringify(load(file).map((cfg) => (cfg && typeof cfg === 'object' && !Array.isArray(cfg) ? prepare(route(cfg), target) : null))));
    else if (cmd === 'anonymize' && file) anonymize(file, target);
    else { console.log('node scripts/sub.mjs check <файл>\nnode scripts/sub.mjs test <файл>\nnode scripts/sub.mjs anonymize <файл> <куда>'); process.exit(1); }
  } catch (error) { console.error('Ошибка: ' + error.message); process.exit(1); }
}
