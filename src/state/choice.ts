// Выбор на экранах «Приложения» и «Сайты»: отметки, свои локации и подписи. Без React, под тестами.
// То же самое в ядре — crates/abs-core/src/apps.rs и sites.rs.
import type { I18n } from '../i18n';
import type { Choice, ChoiceSplit } from '../vpn/types';

/** Разных локаций сразу, у приложений и сайтов вместе: `MAX_PLACES` в crates/abs-core/src/places.rs. */
export const MAX_PLACES = 8;

export const NO_CHOICE: Choice = { mode: 'except', except: [], only: [], places: {} };

/** Отмеченные в нынешнем режиме. */
export function chosen(choice: Choice): string[] {
  return choice[choice.mode];
}

/** Отметить или снять отметку. Второй список не меняется, его локации тоже. */
export function toggle(choice: Choice, id: string): Choice {
  const list = chosen(choice);
  const on = list.includes(id);
  const next = { ...choice, [choice.mode]: on ? list.filter((x) => x !== id) : [...list, id].sort() };
  return on && !next.except.includes(id) && !next.only.includes(id) ? setPlace(next, id, null) : next;
}

/** Своя локация. `null` — без неё: в «Все, кроме выбранных» это «без VPN», в «Только выбранные» — как на главной. */
export function setPlace(choice: Choice, id: string, place: string | null): Choice {
  const places = Object.fromEntries(Object.entries(choice.places).filter(([key]) => key !== id));
  if (place !== null) places[id] = place;
  return { ...choice, places };
}

/** Сколько выбрано; `ids` — только эти. */
export function splitOf(choice: Choice, ids: readonly string[] = chosen(choice)): ChoiceSplit {
  return { mode: choice.mode, count: ids.length, placed: ids.filter((id) => id in choice.places).length };
}

/** Кто-то идёт мимо VPN. Своя локация — тоже VPN. */
export function pastVpn(split: ChoiceSplit | null | undefined): boolean {
  if (!split || split.count === 0) return false;
  return split.mode === 'only' || split.count > split.placed;
}

/** Локации, которые уже заняты. */
export function usedPlaces(...choices: Choice[]): Set<string> {
  return new Set(choices.flatMap((choice) => chosen(choice).flatMap((id) => choice.places[id] ?? [])));
}

/**
 * Локации, которые возьмёт туннель. Окно выбора больше восьми не даёт, но лишнее бывает: пропавшая
 * локация вернулась или сменили режим. Кого оставить, Rust решает так же: `chosen` в src-tauri/src/vpn.rs.
 * `known` — все, что есть в подписке.
 */
export function livePlaces(known: ReadonlySet<string>, ...choices: Choice[]): Set<string> {
  const used = [...usedPlaces(...choices)].filter((place) => known.has(place));
  return new Set(used.sort((a, b) => (a < b ? -1 : 1)).slice(0, MAX_PLACES));
}

/** У скольких из выбранных должна работать своя локация; `ids` — только эти. */
export function placedNow(choice: Choice, live: ReadonlySet<string>, ids: readonly string[] = chosen(choice)): number {
  return ids.filter((id) => live.has(choice.places[id] ?? '')).length;
}

/** «3 приложения без VPN» — одинаково в настройках, на главной и над списком. */
export function splitText(what: 'apps' | 'sites', split: ChoiceSplit, { t, tp }: I18n): string {
  const { mode, count, placed } = split;
  if (count === 0) return t(`${what}.count.all`);
  if (mode === 'only') return tp(`${what}.count.only`, count);
  return count > placed ? tp(`${what}.count.except`, count - placed) : tp(`${what}.count.placed`, placed);
}
