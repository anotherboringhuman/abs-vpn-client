// Ключ: design/static/phone-key.html и desktop-key.html. replace — «Заменить ключ» из настроек:
// кнопка «Назад», старый ключ работает, пока новый не проверен.
// link — ключ из ссылки absvpn://: подставляется в поле, а если check — сразу проверяется.
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type SyntheticEvent, type ReactElement } from 'react';
import { Button } from '../components/Button';
import { TextField } from '../components/Controls';
import { Mark } from '../components/Logo';
import { config } from '../config';
import { useI18n, type MessageKey } from '../i18n';
import { openUrl, readClipboard, setKeyOnScreen } from '../platform';
import { useLayout } from '../state/hooks';
import { useRouter } from '../state/router';
import { useClient } from '../vpn/context';

export interface KeyLink {
  key: string;
  /** Меняется с каждой ссылкой: экран открывается заново с новым ключом. */
  id: number;
  check: boolean;
}

export function KeyScreen({
  replace,
  link,
  onLinkDone,
}: {
  replace: boolean;
  link: KeyLink | null;
  /** Ключ из ссылки принят или экран закрыт: в следующий раз поле пустое. */
  onLinkDone: () => void;
}): ReactElement {
  const client = useClient();
  const layout = useLayout();
  const { go, back } = useRouter();
  const { t } = useI18n();
  const [value, setValue] = useState(link?.key ?? '');
  const [error, setError] = useState<MessageKey | null>(null);
  const [checking, setChecking] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const phone = layout.kind === 'phone';

  const leave = useCallback(() => {
    onLinkDone();
    back();
  }, [onLinkDone, back]);

  // На ПК курсор сразу в поле: Ctrl+V работает без лишнего нажатия. На телефоне это открыло бы
  // клавиатуру поверх кнопки «Вставить из буфера».
  useEffect(() => {
    if (!phone) inputRef.current?.focus();
    // Только при открытии экрана.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Пока в поле есть ключ, в списке недавних Android вместо экрана пустая карточка.
  const filled = value !== '';
  useLayoutEffect(() => {
    if (!filled) return;
    setKeyOnScreen(true);
    return () => {
      setKeyOnScreen(false);
    };
  }, [filled]);

  // Esc на ПК — назад, как кнопка «Назад».
  useEffect(() => {
    if (!replace) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') leave();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [replace, leave]);

  const check = async (text: string) => {
    if (!text.trim()) {
      setError('key.error.invalid');
      inputRef.current?.focus();
      return;
    }
    setChecking(true);
    setError(null);
    const result = await client.submitKey(text);
    setChecking(false);
    if (result) {
      setError(`key.error.${result}`);
      inputRef.current?.focus();
      return;
    }
    onLinkDone();
    go('home');
  };

  const submit = async (e?: SyntheticEvent) => {
    e?.preventDefault();
    if (checking) return;
    await check(value);
  };

  // Ключ из ссылки проверяем один раз, когда экран открылся с ним.
  const linkChecked = useRef(false);
  useEffect(() => {
    if (!link?.check || linkChecked.current) return;
    linkChecked.current = true;
    void check(link.key);
    // check меняется на каждой отрисовке; запуск нужен только при открытии экрана.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [link]);

  // Первый ключ проверяем сразу после вставки: лишнее «Продолжить» не нужно. Замену ключа
  // человек подтверждает сам, чтобы не сменить рабочий ключ случайно.
  const accept = (text: string) => {
    setValue(text.trim());
    setError(null);
    if (!replace) void check(text);
  };

  const paste = async () => {
    if (checking) return;
    const text = await readClipboard();
    if (text == null) {
      setError('key.pasteFailed');
      inputRef.current?.focus();
      return;
    }
    accept(text);
  };

  const field = (
    <div className="key__field">
      <TextField
        ref={inputRef}
        label={t('key.label')}
        placeholder={`https://${config.subscriptionHosts[0] ?? ''}/…`}
        hint={t('key.hint')}
        {...(error ? { error: t(error) } : {})}
        mono
        value={value}
        autoComplete="off"
        autoCapitalize="off"
        autoCorrect="off"
        spellCheck={false}
        enterKeyHint="go"
        inputMode="url"
        onPaste={(e) => {
          // Вставили в пустое поле руками (Ctrl+V или меню телефона) — то же, что кнопка.
          if (replace || checking || value) return;
          e.preventDefault();
          accept(e.clipboardData.getData('text'));
        }}
        onChange={(e) => {
          setValue(e.target.value);
          if (error) setError(null);
        }}
      />
      <div className="key__paste">
        <Button variant="ghost" size="sm" icon="copy" onClick={() => void paste()}>
          {t('key.paste')}
        </Button>
      </div>
    </div>
  );
  const intro = (
    <div className="key__intro">
      <h1 className="display">{t('key.title')}</h1>
      <p className="body">{t(phone ? 'key.textPhone' : 'key.textDesktop')}</p>
    </div>
  );
  const where = (
    <a
      className="caption key__where"
      href={config.links.getKey}
      onClick={(e) => {
        e.preventDefault();
        void openUrl(config.links.getKey);
      }}
    >
      {t('key.where')}
    </a>
  );
  const backButton = replace ? (
    <Button variant="ghost" size="sm" icon="chevron-left" className="key__back" onClick={leave}>
      {t('key.back')}
    </Button>
  ) : null;

  if (phone) {
    return (
      <form className={replace ? 'key key--phone has-back' : 'key key--phone'} onSubmit={(e) => void submit(e)} noValidate>
        {backButton}
        <Mark height={64} />
        {intro}
        {field}
        <div className="key__spacer" />
        <div className="key__actions">
          <Button type="submit" block loading={checking}>
            {t('key.continue')}
          </Button>
          {where}
        </div>
      </form>
    );
  }
  return (
    <form className="key" onSubmit={(e) => void submit(e)} noValidate>
      <header className="key__header">{backButton}</header>
      <main className="key__main">
        <div className="key__column">
          <Mark height={64} />
          {intro}
          {field}
          <div className="key__row">
            <Button type="submit" loading={checking}>
              {t('key.continue')}
            </Button>
            {where}
          </div>
        </div>
      </main>
    </form>
  );
}
