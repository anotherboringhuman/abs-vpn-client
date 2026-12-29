// Подсказка рядом со значком без подписи: видна при наведении мыши и когда по экрану ходят клавишами.
// Кнопке нужен класс has-tip и aria-label: читалке экрана эта подпись не нужна.
import type { ReactElement } from 'react';
import { cx } from './cx';

export function Tip({ text, side = 'right' }: { text: string; side?: 'right' | 'left' }): ReactElement {
  return (
    <span className={cx('caption', 'abs-tip', `abs-tip--${side}`)} aria-hidden="true">
      {text}
    </span>
  );
}
