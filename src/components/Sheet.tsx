// Окно поверх экрана: на ПК посередине, на телефоне снизу. Список под ним остаётся на месте.
// Фокус внутри держит сам <dialog>, он же возвращает его на нажатую кнопку.
import { useId, useLayoutEffect, useRef, type ReactElement, type ReactNode } from 'react';
import { useI18n } from '../i18n';
import { Button } from './Button';

export interface SheetProps {
  title: ReactNode;
  text?: ReactNode;
  /** Стоит на месте, пока остальное прокручивается: поиск. */
  head?: ReactNode;
  onClose: () => void;
  children: ReactNode;
}

export function Sheet({ title, text, head, onClose, children }: SheetProps): ReactElement {
  const { t } = useI18n();
  const id = useId();
  const ref = useRef<HTMLDialogElement>(null);
  // Закрыть до удаления из страницы: иначе фокус никуда не вернётся.
  useLayoutEffect(() => {
    const dialog = ref.current;
    dialog?.showModal();
    return () => {
      dialog?.close();
    };
  }, []);
  return (
    // Нажатие мимо окна закрывает его; с клавиатуры — Esc (событие cancel).
    <dialog
      ref={ref}
      className="abs-sheet"
      aria-labelledby={id}
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
      onKeyDown={(e) => {
        // Иначе вместе с окном закрылся бы и экран под ним.
        if (e.key === 'Escape') e.stopPropagation();
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="abs-sheet__panel">
        <header className="abs-sheet__head">
          <div className="titlebar">
            <div className="titlebar__text">
              <h2 id={id} className="title-2">
                {title}
              </h2>
              {text ? <span className="caption muted">{text}</span> : null}
            </div>
            <Button variant="ghost" size="sm" icon="close" aria-label={t('place.close')} onClick={onClose} />
          </div>
          {head}
        </header>
        <div className="abs-sheet__body">{children}</div>
      </div>
    </dialog>
  );
}
