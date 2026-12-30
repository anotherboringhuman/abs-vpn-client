// Приложение или сайт с галочкой. В макете такой строки нет: собрана из строки сервера и значка
// `check`. Не переключатель: в «Все, кроме выбранных» включённый значил бы «без VPN», а читался бы
// как «VPN включён». Поэтому у отмеченной строки ещё и кнопка с тем, что с ней будет: «Без VPN»
// или локация. Галочка срабатывает по всей строке, кнопка лежит поверх.
import { memo, type ReactElement } from 'react';
import { useI18n } from '../i18n';
import { cx } from './cx';
import { Flag } from './Flag';
import { Icon } from './Icon';

export interface PickRowProps {
  id: string;
  name: string;
  /** Вторая строка: где лежит приложение, что отмечается отдельно. */
  note: string | undefined;
  /** Картинка; пока не прочитана или её нет — первая буква названия. */
  icon: string | undefined;
  /** Картинка во весь квадрат: углы скругляет строка, как у флага. */
  framed?: boolean;
  checked: boolean;
  /** Что будет с отмеченным: «Без VPN», «Через VPN» или локация. */
  place: string;
  /** Страна локации. */
  country: string | null;
  /** Обработчики должны быть постоянными: иначе перерисуются все строки. */
  onToggle: (id: string) => void;
  onPlace: (id: string) => void;
}

export const PickRow = memo(function PickRow({ id, name, note, icon, framed, checked, place, country, onToggle, onPlace }: PickRowProps): ReactElement {
  const { t } = useI18n();
  const picture = icon ? <img className={framed ? undefined : 'abs-pick__icon'} src={icon} alt="" width={28} height={28} /> : null;
  return (
    <div className="abs-row abs-pick">
      <button
        type="button"
        role="checkbox"
        aria-checked={checked}
        className="abs-pick__main"
        onClick={() => {
          onToggle(id);
        }}
      >
        {!picture ? (
          <span className="abs-pick__icon is-empty caption" aria-hidden="true">
            {Array.from(name)[0]?.toUpperCase()}
          </span>
        ) : framed ? (
          <span className="abs-flag">{picture}</span>
        ) : (
          picture
        )}
        <span className="abs-row__text">
          <span className="headline abs-row__title">{name}</span>
          {note ? <span className="caption abs-row__sub">{note}</span> : null}
        </span>
      </button>
      {checked ? (
        <button
          type="button"
          className="caption abs-pick__place"
          aria-label={t('place.change', { name, place })}
          aria-haspopup="dialog"
          onClick={() => {
            onPlace(id);
          }}
        >
          {country ? <Flag code={country} /> : null}
          <span className="abs-pick__label">{place}</span>
          <Icon name="chevron-down" size={14} strokeWidth={2} />
        </button>
      ) : null}
      <span className={cx('abs-pick__check', checked && 'is-on')} aria-hidden="true">
        {checked ? <Icon name="check" size={18} strokeWidth={2.5} /> : null}
      </span>
    </div>
  );
});
