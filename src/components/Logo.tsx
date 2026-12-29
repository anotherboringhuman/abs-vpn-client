// Знак ABS VPN (assets/logo/mark-*.svg) и название рядом: Onest 800.
import type { ReactElement } from 'react';
import { useI18n } from '../i18n';

const MARK =
  'M18 213 L11 301 L57 306 L0 390 L78 443 L165 314 L58 305 L113 220Z M354 0 L247 21 L115 218 L223 228 L167 312 L306 324 L290 233 L402 241 L420 333 L308 325 L327 424 L434 403 L420 333 L458 335 L465 247 L405 243 L401 240Z M273 153 L289 233 L224 229 L224 225Z';

export function Mark({ height = 30 }: { height?: number }): ReactElement {
  return (
    <svg className="abs-mark" width={Math.round((height * 465) / 443)} height={height} viewBox="0 0 465 443" aria-hidden="true">
      <path fill="currentColor" fillRule="evenodd" d={MARK} />
    </svg>
  );
}

/** Знак с названием; `compact` — только знак: в узком меню. */
export function Brand({ compact }: { compact?: boolean }): ReactElement {
  const { t } = useI18n();
  if (compact) return <Mark />;
  return (
    <div className="abs-brand">
      <Mark />
      <span className="abs-brand__name">{t('app.name')}</span>
    </div>
  );
}
