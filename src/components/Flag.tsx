// Флаг страны: SVG 28×28 из assets/flags (flag-icons 7.8.0, MIT), radius-sm, без обводки.
import type { ReactElement } from 'react';

const FLAGS = import.meta.glob<string>('../../assets/flags/*.svg', { eager: true, query: '?url', import: 'default' });

export function flagUrl(code: string): string | undefined {
  return FLAGS[`../../assets/flags/${code.toLowerCase()}.svg`];
}

export function Flag({ code }: { code: string }): ReactElement {
  const url = flagUrl(code);
  return url ? (
    <span className="abs-flag">
      <img src={url} alt="" width={28} height={28} />
    </span>
  ) : (
    <span className="abs-flag is-empty" aria-hidden="true" />
  );
}
