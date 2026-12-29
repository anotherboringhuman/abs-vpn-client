// «Обновить подписку»: над списком серверов и, если попросили во «Внешнем виде», на главной.
import type { ReactElement } from 'react';
import { useI18n } from '../i18n';
import { useClient, useSnapshot } from '../vpn/context';
import { Icon } from './Icon';
import { Tip } from './Tip';

export function RefreshButton({ onClick }: { onClick?: () => void }): ReactElement {
  const { t } = useI18n();
  const client = useClient();
  const { refreshing } = useSnapshot().list;
  return (
    <button
      type="button"
      className="refresh has-tip"
      aria-label={t('servers.refresh')}
      aria-busy={refreshing}
      onClick={() => {
        client.refresh();
        onClick?.();
      }}
    >
      <Icon name="refresh" size={20} className={refreshing ? 'is-spin' : undefined} />
      <Tip text={t('servers.refresh')} side="left" />
    </button>
  );
}
