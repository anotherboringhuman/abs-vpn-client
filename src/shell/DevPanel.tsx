// Скрытая панель разработчика: переключает состояния заглушки, чтобы посмотреть все экраны.
// Открывается семью нажатиями на версию или Ctrl+Shift+D. Только в тестовых сборках.
import { useEffect, useRef, useState, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { Segmented } from '../components/Controls';
import { ListGroup } from '../components/Lists';
import { useI18n, type MessageKey } from '../i18n';
import type { ConnectOutcome, DevScenario, Drop, MockControls } from '../vpn/mock';
import { RouteCheck } from './RouteCheck';

const DROPS: { value: Drop; label: MessageKey }[] = [
  { value: 'blocked', label: 'dev.drop' },
  { value: 'offline', label: 'dev.dropOffline' },
  { value: 'server', label: 'dev.dropServer' },
  { value: 'portal', label: 'dev.dropPortal' },
  { value: 'dead', label: 'dev.dropDead' },
];

const OUTCOMES: { value: ConnectOutcome; label: MessageKey }[] = [
  { value: 'ok', label: 'dev.connectOk' },
  { value: 'serverDown', label: 'home.error.serverDown.title' },
  { value: 'offline', label: 'home.error.offline.title' },
  { value: 'otherVpn', label: 'home.error.otherVpn.title' },
  { value: 'service', label: 'home.error.service.title' },
  { value: 'permission', label: 'home.error.permission.title' },
  { value: 'devices', label: 'home.error.devices.title' },
  { value: 'traffic', label: 'home.error.traffic.title' },
  { value: 'expired', label: 'home.error.expired.title' },
];

export function DevPanel({ dev, onClose }: { dev: MockControls; onClose: () => void }): ReactElement {
  const { t } = useI18n();
  const [scenario, setScenario] = useState<DevScenario>(() => dev.getScenario());
  const closeRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    closeRef.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [onClose]);

  const change = (patch: Partial<DevScenario>) => {
    dev.setScenario(patch);
    setScenario(dev.getScenario());
  };

  return (
    <div
      className="dev"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="dev__panel" role="dialog" aria-modal="true" aria-labelledby="dev-title">
        <div className="titlebar">
          <div className="titlebar__text">
            <h2 id="dev-title" className="title-2">
              {t('dev.title')}
            </h2>
            <span className="caption dev__hint">{t(dev.fakeData ? 'dev.hint' : 'dev.hintNative')}</span>
          </div>
          <Button ref={closeRef} variant="ghost" size="sm" icon="close" aria-label={t('dev.close')} onClick={onClose} />
        </div>

        <RouteCheck dev={dev} />

        {dev.fakeData ? (
          <>
        <ListGroup title={t('dev.key')} bare>
          <Segmented
            label={t('dev.key')}
            value={scenario.hasKey ? 'yes' : 'no'}
            options={[
              { value: 'yes', label: t('dev.keyYes') },
              { value: 'no', label: t('dev.keyNo') },
            ]}
            onChange={(v) => {
              change({ hasKey: v === 'yes' });
            }}
          />
        </ListGroup>
        <p className="caption dev__hint">{t('dev.keyRules')}</p>

        <ListGroup title={t('dev.subscription')} bare>
          <Segmented
            label={t('dev.subscription')}
            value={scenario.subscription}
            options={[
              { value: 'active', label: t('dev.subActive') },
              { value: 'soon', label: t('dev.subSoon') },
              { value: 'expired', label: t('dev.subExpired') },
              { value: 'unlimited', label: t('dev.subUnlimited') },
            ]}
            onChange={(v) => {
              change({ subscription: v });
            }}
          />
        </ListGroup>

        <ListGroup title={t('dev.list')} bare>
          <div className="dev__chips">
            {(
              [
                ['design', 'dev.listDesign'],
                ['extended', 'dev.listExtended'],
                ['long', 'dev.listLong'],
                ['loading', 'dev.listLoading'],
                ['empty', 'dev.listEmpty'],
              ] as const
            ).map(([value, label]) => (
              <Button
                key={value}
                size="sm"
                variant={scenario.list === value ? 'primary' : 'secondary'}
                aria-pressed={scenario.list === value}
                onClick={() => {
                  change({ list: value });
                }}
              >
                {t(label)}
              </Button>
            ))}
          </div>
        </ListGroup>

          </>
        ) : null}

        <ListGroup title={t('dev.connect')} bare>
          <div className="dev__chips">
            {OUTCOMES.map((o) => (
              <Button
                key={o.value}
                size="sm"
                variant={scenario.connect === o.value ? 'primary' : 'secondary'}
                aria-pressed={scenario.connect === o.value}
                onClick={() => {
                  change({ connect: o.value });
                }}
              >
                {t(o.label)}
              </Button>
            ))}
          </div>
        </ListGroup>

        <ListGroup title={t('dev.update')} bare>
          <Segmented
            label={t('dev.update')}
            value={scenario.update ? 'yes' : 'no'}
            options={[
              { value: 'no', label: t('dev.updateNo') },
              { value: 'yes', label: t('dev.updateYes') },
            ]}
            onChange={(v) => {
              change({ update: v === 'yes' });
            }}
          />
        </ListGroup>

        <div className="dev__chips">
          {DROPS.map((drop) => (
            <Button key={drop.value} size="sm" variant="secondary" onClick={() => { dev.dropConnection(drop.value); }}>
              {t(drop.label)}
            </Button>
          ))}
          <Button size="sm" variant="secondary" onClick={() => { dev.recheck(); }}>
            {t('dev.recheck')}
          </Button>
        </div>
      </div>
    </div>
  );
}
