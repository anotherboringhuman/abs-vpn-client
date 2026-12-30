// Общее у «Приложений» и «Сайтов»: шапка с поиском и выбор режима. На Android — вложенный экран
// настроек со стрелкой «Назад», на ПК — своя вкладка.
import type { ReactElement, ReactNode } from 'react';
import { Button } from '../components/Button';
import { ChoiceList, TextField } from '../components/Controls';
import { ListGroup } from '../components/Lists';
import { useI18n } from '../i18n';
import { useLayout } from '../state/hooks';
import { useRouter } from '../state/router';
import type { ChoiceMode } from '../vpn/types';

export interface PickScreenProps {
  title: string;
  /** Подсказка в поиске. */
  search: string;
  query: string;
  onQuery: (query: string) => void;
  /** Кнопка справа от заголовка. */
  action: ReactNode;
  children: ReactNode;
}

export function PickScreen({ title, search, query, onQuery, action, children }: PickScreenProps): ReactElement {
  const { t } = useI18n();
  const { back } = useRouter();
  const layout = useLayout();
  const phone = layout.kind === 'phone';
  const header = (
    <>
      <div className="titlebar">
        <h1 className="title-1">{title}</h1>
        {action}
      </div>
      <TextField
        aria-label={search}
        placeholder={search}
        value={query}
        enterKeyHint="search"
        autoComplete="off"
        spellCheck={false}
        onChange={(e) => {
          onQuery(e.target.value);
        }}
      />
    </>
  );
  if (layout.platform !== 'android') {
    return phone ? (
      <>
        <header className="phone__header">{header}</header>
        <main className="phone__scroll">{children}</main>
      </>
    ) : (
      <div className="desk__column">
        <div className="servers__head">{header}</div>
        {children}
      </div>
    );
  }
  const backButton = (
    <Button variant="ghost" size="sm" icon="chevron-left" className="key__back" onClick={back}>
      {t('key.back')}
    </Button>
  );
  if (phone) {
    return (
      <div className="phone">
        <header className="phone__header apps__header">
          {backButton}
          {header}
        </header>
        <main className="phone__scroll apps__scroll">{children}</main>
      </div>
    );
  }
  return (
    <div className="key">
      <header className="key__header">{backButton}</header>
      <main className="key__main">
        <div className="key__column">
          <div className="servers__head">{header}</div>
          {children}
        </div>
      </main>
    </div>
  );
}

export interface ModeGroupProps {
  title: string;
  footer: string;
  mode: ChoiceMode;
  onChange: (mode: ChoiceMode) => void;
  /** Пояснения под «Все, кроме выбранных» и «Только выбранные». */
  except: string;
  only: string;
}

export function ModeGroup({ title, footer, mode, onChange, except, only }: ModeGroupProps): ReactElement {
  const { t } = useI18n();
  return (
    <ListGroup title={title} footer={footer}>
      <ChoiceList
        label={title}
        value={mode}
        onChange={onChange}
        options={[
          { value: 'except', label: t('apps.mode.except'), text: except },
          { value: 'only', label: t('apps.mode.only'), text: only },
        ]}
      />
    </ListGroup>
  );
}
