// «О приложении»: версии, из чего сделано и лицензии. Макета нет: собрано
// из экрана «Заменить ключ» и строк настроек, как подсказка про Kill Switch.
import { useEffect, useState, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { Icon } from '../components/Icon';
import { ListGroup, SettingRow } from '../components/Lists';
import { useI18n } from '../i18n';
import { openUrl } from '../platform';
import { useLayout } from '../state/hooks';
import { useRouter } from '../state/router';

/** Список собирает scripts/licenses.mjs. */
interface LicenseGroup {
  id: string;
  items: { name: string; copyright: string }[];
  texts: string[];
}

/** Главное, из чего сделано приложение. Лицензии — как у авторов. */
const PARTS: { name: string; license: string; url: string; windows?: boolean }[] = [
  { name: `Xray ${__CORE_VERSION__}`, license: 'MPL-2.0', url: 'https://github.com/XTLS/Xray-core' },
  { name: 'libXray', license: 'MIT', url: 'https://github.com/XTLS/libXray' },
  { name: 'Wintun', license: 'Prebuilt Binaries License', url: 'https://www.wintun.net', windows: true },
  { name: 'RoscomVPN geosite', license: 'MIT', url: 'https://github.com/anotherboringhuman/roscomvpn-geosite' },
  { name: 'RoscomVPN geoip', license: 'MIT', url: 'https://github.com/hydraponique/roscomvpn-geoip' },
  { name: 'Tauri', license: 'Apache-2.0', url: 'https://tauri.app' },
  { name: 'flag-icons', license: 'MIT', url: 'https://github.com/lipis/flag-icons' },
  { name: 'Onest', license: 'OFL-1.1', url: 'https://fonts.google.com/specimen/Onest' },
  { name: 'JetBrains Mono', license: 'OFL-1.1', url: 'https://github.com/JetBrains/JetBrainsMono' },
];

/** Название лицензии; по нажатию — библиотеки с авторами и полный текст. */
function LicenseRow({ group }: { group: LicenseGroup }): ReactElement {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  return (
    <div className="license">
      <button type="button" className="abs-row abs-setting is-link" aria-expanded={open} onClick={() => { setOpen(!open); }}>
        <span className="abs-row__text">
          <span className="headline abs-row__title">{group.id}</span>
          <span className="caption abs-row__sub">{t('about.count', { n: group.items.length })}</span>
        </span>
        <Icon name="chevron-right" size={20} className={open ? 'abs-setting__chev license__chev is-open' : 'abs-setting__chev license__chev'} />
      </button>
      {open ? (
        <div className="license__body caption">
          <ul>
            {group.items.map((item) => (
              <li key={item.name}>
                <b>{item.name}</b>
                {item.copyright ? ` — ${item.copyright}` : null}
              </li>
            ))}
          </ul>
          {group.texts.map((text) => (
            <p key={text}>{text}</p>
          ))}
        </div>
      ) : null}
    </div>
  );
}

export function AboutScreen(): ReactElement {
  const { t } = useI18n();
  const { back } = useRouter();
  const layout = useLayout();
  const phone = layout.kind === 'phone';
  const [licenses, setLicenses] = useState<LicenseGroup[]>([]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') back();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [back]);

  // Тексты большие, а нужны редко: отдельный файл, который читается только здесь.
  useEffect(() => {
    let alive = true;
    void import('../licenses.json').then((file) => {
      if (alive) setLicenses(file.default);
    });
    return () => {
      alive = false;
    };
  }, []);

  const backButton = (
    <Button variant="ghost" size="sm" icon="chevron-left" className="key__back" onClick={back}>
      {t('key.back')}
    </Button>
  );
  const body = (
    <>
      <div className="key__intro guide__intro">
        <h1 className="title-1">{t('about.title')}</h1>
        <p className="body">{t('app.version', { version: __APP_VERSION__ })}</p>
      </div>
      <ListGroup title={t('about.parts')}>
        {PARTS.filter((part) => !part.windows || layout.platform === 'windows').map((part) => (
          <SettingRow
            key={part.name}
            title={part.name}
            description={part.license}
            external
            onClick={() => void openUrl(part.url)}
          />
        ))}
      </ListGroup>
      {licenses.length ? (
        <ListGroup title={t('about.licenses')} footer={t('about.source')}>
          {licenses.map((group) => (
            <LicenseRow key={group.id} group={group} />
          ))}
        </ListGroup>
      ) : null}
    </>
  );

  if (phone) {
    return (
      <main className="key key--phone has-back guide">
        {backButton}
        {body}
      </main>
    );
  }
  return (
    <div className="key">
      <header className="key__header">{backButton}</header>
      <main className="key__main">
        <div className="key__column">{body}</div>
      </main>
    </div>
  );
}
