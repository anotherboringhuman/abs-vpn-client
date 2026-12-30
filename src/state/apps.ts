// Экран «Приложения»: порядок строк, поиск, вторая строка и сколько приложений делит VPN.
import type { I18n } from '../i18n';
import type { Apps, ChoiceSplit, InstalledApp } from '../vpn/types';
import { chosen, splitOf } from './choice';
import { norm } from './format';

/**
 * Отмеченные приложения, которые есть на телефоне. Из самого выбора остальные не убираем: Android
 * прячет отключённые и убранные в архив, а когда они вернутся, выбор должен действовать.
 */
export function markedApps(apps: Apps, installed: InstalledApp[]): Set<string> {
  const all = new Set(chosen(apps));
  return new Set(installed.map((app) => app.id).filter((id) => all.has(id)));
}

/** Сколько приложений делит VPN. В «Только выбранных» все отмеченные удалены — ноль: через VPN идут все. */
export function workingApps(apps: Apps, installed: InstalledApp[]): ChoiceSplit {
  const marked = markedApps(apps, installed);
  const alive = apps.mode === 'except' || installed.some((app) => marked.has(app.id) && !app.missing);
  return splitOf(apps, alive ? [...marked] : []);
}

/** Сначала отмеченные, потом остальные; внутри — по алфавиту. Помощник — сразу под тем, кто его запустил. */
export function sortApps(installed: InstalledApp[], first: readonly string[], locale: string): InstalledApp[] {
  const top = new Set(first);
  const names = new Intl.Collator(locale, { sensitivity: 'base', numeric: true });
  return [...installed].sort(
    (a, b) =>
      Number(top.has(b.id)) - Number(top.has(a.id)) ||
      names.compare(a.from ?? a.name, b.from ?? b.name) ||
      Number(!!a.from) - Number(!!b.from) ||
      names.compare(a.name, b.name),
  );
}

/** Поиск по названию, без учёта регистра и «ё». Вместе с приложением находятся и его помощники. */
export function matchesApp(app: InstalledApp, query: string): boolean {
  return [app.name, app.from ?? ''].some((name) => norm(name).includes(norm(query).trim()));
}

/** Вторая строка под названием. */
export function appNote(app: InstalledApp, { t }: I18n): string | undefined {
  if (app.missing) return t('apps.missing');
  if (app.from) return t('apps.from', { name: app.from });
  return app.gamesApart ? t('apps.gamesApart') : app.path;
}
