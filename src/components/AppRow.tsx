// Приложение телефона или компьютера с галочкой. В макете такой строки нет: собрана из строки сервера и значка
// `check`. Не переключатель: в «Все, кроме выбранных» включённый значил бы «без VPN», а читался бы
// как «VPN включён». Поэтому у отмеченной строки ещё и подпись, что с ней будет.
import { memo, type ReactElement } from 'react';
import { cx } from './cx';
import { Icon } from './Icon';

export interface AppRowProps {
  id: string;
  name: string;
  /** Вторая строка: где лежит приложение, которое человек добавил сам. */
  note: string | undefined;
  /** Значок (data:); пока не прочитан — первая буква названия. */
  icon: string | undefined;
  checked: boolean;
  /** Что значит отметка: «без VPN» или «через VPN». */
  mark: string;
  /** Обработчик должен быть постоянным: иначе перерисуются все строки. */
  onToggle: (id: string) => void;
}

export const AppRow = memo(function AppRow({ id, name, note, icon, checked, mark, onToggle }: AppRowProps): ReactElement {
  return (
    <button
      type="button"
      role="checkbox"
      aria-checked={checked}
      className="abs-row abs-app"
      onClick={() => {
        onToggle(id);
      }}
    >
      {icon ? (
        <img className="abs-app__icon" src={icon} alt="" width={28} height={28} />
      ) : (
        <span className="abs-app__icon is-empty caption" aria-hidden="true">
          {Array.from(name)[0]?.toUpperCase()}
        </span>
      )}
      <span className="abs-row__text">
        <span className="headline abs-row__title">{name}</span>
        {note ? <span className="caption abs-row__sub">{note}</span> : null}
      </span>
      {checked ? <span className="caption abs-app__mark">{mark}</span> : null}
      <span className={cx('abs-app__check', checked && 'is-on')} aria-hidden="true">
        {checked ? <Icon name="check" size={18} strokeWidth={2.5} /> : null}
      </span>
    </button>
  );
});
