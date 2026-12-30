// Android: как включить и выключить Kill Switch. Это настройка самой системы, приложение может
// только показать, где она. Макета нет: собрано из экрана «Заменить ключ» и строк настроек.
import { useEffect, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { Notice } from '../components/Controls';
import { ListGroup } from '../components/Lists';
import { useI18n } from '../i18n';
import { openAndroidVpnSettings } from '../platform';
import { pastVpn, splitOf } from '../state/choice';
import { useLayout } from '../state/hooks';
import { useRouter } from '../state/router';
import { useSnapshot } from '../vpn/context';

const STEPS = ['settings.killSwitch.guide.step1', 'settings.killSwitch.guide.step2', 'settings.killSwitch.guide.step3', 'settings.killSwitch.guide.step4'] as const;

export function KillSwitchScreen(): ReactElement {
  const { t } = useI18n();
  const { back } = useRouter();
  const phone = useLayout().kind === 'phone';
  const split = pastVpn(splitOf(useSnapshot().settings.apps));

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') back();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [back]);

  const backButton = (
    <Button variant="ghost" size="sm" icon="chevron-left" className="key__back" onClick={back}>
      {t('key.back')}
    </Button>
  );
  const body = (
    <>
      <div className="key__intro guide__intro">
        <h1 className="title-1">{t('settings.killSwitch.title')}</h1>
        <p className="body">{t('settings.killSwitch.guide.text')}</p>
      </div>
      {split ? <Notice title={t('settings.killSwitch.guide.apps.title')}>{t('settings.killSwitch.guide.apps.text')}</Notice> : null}
      <ListGroup title={t('settings.killSwitch.guide.on')} footer={t('settings.killSwitch.guide.note')}>
        <ol className="guide__steps">
          {STEPS.map((step, i) => (
            <li key={step} className="abs-row">
              <span className="mono-small guide__number" aria-hidden="true">
                {i + 1}
              </span>
              <span className="body">{t(step)}</span>
            </li>
          ))}
        </ol>
      </ListGroup>
      <ListGroup title={t('settings.killSwitch.guide.off')}>
        <p className="abs-row body guide__off">{t('settings.killSwitch.guide.offText')}</p>
      </ListGroup>
    </>
  );
  const action = (
    <Button block={phone} onClick={() => { openAndroidVpnSettings(); }}>
      {t('settings.killSwitch.guide.action')}
    </Button>
  );

  if (phone) {
    return (
      <main className="key key--phone has-back guide">
        {backButton}
        {body}
        <div className="key__spacer" />
        <div className="key__actions">{action}</div>
      </main>
    );
  }
  return (
    <div className="key">
      <header className="key__header">{backButton}</header>
      <main className="key__main">
        <div className="key__column">
          {body}
          <div className="key__row">{action}</div>
        </div>
      </main>
    </div>
  );
}
