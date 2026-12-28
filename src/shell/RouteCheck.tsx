// «Куда пойдёт сайт»: какое правило владельца сработает и какой это выход (docs/core.md,
// «Сверка маршрутов»). Ответ даёт само ядро. Часть скрытой панели разработчика.
import { useEffect, useRef, useState, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { TextField } from '../components/Controls';
import { ListGroup, SettingRow } from '../components/Lists';
import { useI18n, type MessageKey } from '../i18n';
import { selectedServer, useServerView } from '../state/hooks';
import { useSnapshot } from '../vpn/context';
import type { MockControls, RouteError, RouteExit, RouteHit, RouteView } from '../vpn/mock';

/** Сайты, которыми владелец сверяет роутинг. */
const SITES = '2ip.ru mail.ru yandex.ru gosuslugi.ru faceit.com steamcontent.com youtube.com instagram.com chatgpt.com github.com';

const EXITS: Record<RouteExit, MessageKey> = {
  direct: 'dev.route.direct',
  vpn: 'dev.route.vpn',
  block: 'dev.route.block',
  dns: 'dev.route.dns',
  unknown: 'dev.route.unknown',
};

const ERRORS: Record<RouteError, MessageKey> = {
  host: 'dev.route.error.host',
  server: 'dev.route.error.server',
  config: 'dev.route.error.config',
  offline: 'dev.route.error.offline',
  failed: 'dev.route.error.failed',
};

const KINDS: { kind: RouteHit['kind']; label: MessageKey }[] = [
  { kind: 'site', label: 'dev.route.site' },
  { kind: 'quic', label: 'dev.route.quic' },
  { kind: 'torrent', label: 'dev.route.torrent' },
];

interface Row {
  host: string;
  answer: RouteView | RouteError;
}

/** Длинный список сайтов в правиле целиком не нужен: по началу правило узнаётся. */
function short(text: string): string {
  return text.length > 140 ? `${text.slice(0, 140)}…` : text;
}

export function RouteCheck({ dev }: { dev: MockControls }): ReactElement {
  const { t } = useI18n();
  const snap = useSnapshot();
  const view = useServerView();
  const selected = selectedServer(snap);
  const location = selected ? view(selected.server, undefined, selected.best, false).name : '—';
  const [input, setInput] = useState(SITES);
  const [rows, setRows] = useState<Row[]>([]);
  const [busy, setBusy] = useState(false);
  const open = useRef(true);

  useEffect(() => {
    open.current = true;
    return () => {
      open.current = false;
    };
  }, []);

  const run = async () => {
    const hosts = input.split(/[\s,;]+/).filter(Boolean);
    if (busy || hosts.length === 0) return;
    setBusy(true);
    setRows([]);
    for (const host of hosts) {
      const answer = await dev.route(host);
      if (!open.current) return;
      setRows((rows) => [...rows, { host, answer }]);
    }
    setBusy(false);
  };

  const rule = (hit: RouteHit) =>
    hit.rule === null ? t('dev.route.noRule', { tag: hit.tag }) : t('dev.route.rule', { n: hit.rule, tag: hit.tag });

  const details = (view: RouteView) => (
    <>
      {KINDS.map(({ kind, label }) => {
        const hit = view.hits.find((h) => h.kind === kind);
        if (!hit) return null;
        return (
          <span key={kind} className="dev__route-line">
            {t(label)}: {t(EXITS[hit.exit])} · {rule(hit)}
          </span>
        );
      })}
      {view.hits[0]?.text ? <span className="dev__route-line mono-small">{short(view.hits[0].text)}</span> : null}
      {view.no_address ? <span className="dev__route-line">{t('dev.route.noAddress')}</span> : null}
    </>
  );

  return (
    <ListGroup title={t('dev.route.title')} bare>
      <form
        className="dev__route"
        onSubmit={(e) => {
          e.preventDefault();
          void run();
        }}
      >
        <TextField
          label={t('dev.route.input')}
          hint={t('dev.route.hint', { location })}
          value={input}
          autoCapitalize="none"
          autoCorrect="off"
          spellCheck={false}
          onChange={(e) => {
            setInput(e.target.value);
          }}
        />
        <Button type="submit" variant="secondary" disabled={busy}>
          {t(busy ? 'dev.route.busy' : 'dev.route.check')}
        </Button>
      </form>
      {rows.length > 0 ? (
        <ListGroup label={t('dev.route.title')} role="group">
          {rows.map(({ host, answer }, i) =>
            typeof answer === 'string' ? (
              <SettingRow key={i} title={host} description={t(ERRORS[answer])} />
            ) : (
              <SettingRow
                key={i}
                title={answer.host}
                value={t(EXITS[answer.hits[0]?.exit ?? 'unknown'])}
                description={details(answer)}
              />
            ),
          )}
        </ListGroup>
      ) : null}
    </ListGroup>
  );
}
