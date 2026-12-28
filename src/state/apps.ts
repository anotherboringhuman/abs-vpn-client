// Экран «Приложения»: порядок строк, поиск и подпись «сколько приложений без VPN».
import type { I18n } from '../i18n';
import type { Apps, AppsSplit, InstalledApp } from '../vpn/types';
import { norm } from './format';

/** Отмеченные приложения нынешнего режима. */
export function chosenApps(apps: Apps): string[] {
  return apps[apps.mode];
}

/** Отметить приложение или снять отметку. Второй список не меняется. */
export function toggleApp(apps: Apps, id: string): Apps {
  const list = apps[apps.mode];
  return { ...apps, [apps.mode]: list.includes(id) ? list.filter((x) => x !== id) : [...list, id].sort() };
}

/**
 * Отмеченные приложения, которые есть на телефоне. Из самого выбора остальные не убираем: Android
 * прячет отключённые и убранные в архив, а когда они вернутся, выбор должен действовать.
 */
export function markedApps(apps: Apps, installed: InstalledApp[]): Set<string> {
  const chosen = new Set(chosenApps(apps));
  return new Set(installed.map((app) => app.id).filter((id) => chosen.has(id)));
}

/** Сколько приложений делит VPN. В «Только выбранных» все отмеченные удалены — ноль: через VPN идут все. */
export function workingApps(apps: Apps, installed: InstalledApp[]): number {
  const marked = markedApps(apps, installed);
  const alive = apps.mode === 'except' || installed.some((app) => marked.has(app.id) && !app.missing);
  return alive ? marked.size : 0;
}

/** Сначала отмеченные, потом остальные; внутри — по алфавиту. Помощник — сразу под тем, кто его запустил. */
export function sortApps(installed: InstalledApp[], first: readonly string[], locale: string): InstalledApp[] {
  const chosen = new Set(first);
  const names = new Intl.Collator(locale, { sensitivity: 'base', numeric: true });
  return [...installed].sort(
    (a, b) =>
      Number(chosen.has(b.id)) - Number(chosen.has(a.id)) ||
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

/** «3 приложения без VPN» — одинаково в настройках, на главной и над списком. */
export function appsText({ mode, count }: AppsSplit, { t, tp }: I18n): string {
  if (count === 0) return t('apps.count.all');
  return tp(mode === 'except' ? 'apps.count.except' : 'apps.count.only', count);
}
