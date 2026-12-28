// Значки меток рядом с названием сервера и в легенде «Что значат значки».
// В легенде значок того же размера, что и в строках.
import type { ReactElement } from 'react';
import { Icon } from './Icon';

export type MarkerId = 'gemini' | 'torrent';

export function MarkerIcon({ id, title }: { id: MarkerId; title: string }): ReactElement {
  return (
    <span className="abs-marker" title={title}>
      <Icon name={id} size={18} strokeWidth={1.9} />
    </span>
  );
}

export function LegendIcon({ id }: { id: MarkerId }): ReactElement {
  return (
    <span className="abs-legend__icon">
      <Icon name={id} size={18} strokeWidth={1.9} />
    </span>
  );
}
