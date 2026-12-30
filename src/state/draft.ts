import { useEffect, useRef, useState } from 'react';
import type { Choice } from '../vpn/types';

/**
 * Выбор на экранах «Приложения» и «Сайты». Отдаётся VPN, когда экран закрыли или приложение
 * свернули, — даже прежний: VPN сам сверит его с тем, что у него стоит. Приложение поставили заново
 * или прошлый раз выбор не записался — достаточно зайти на экран. Совпало — VPN ничего не делает.
 *
 * `onBlur` — отдать и тогда, когда человек перешёл в другое окно: на ПК он идёт проверять,
 * как теперь работает приложение или сайт, а наше окно остаётся открытым.
 */
export function useDraft(saved: Choice, save: (choice: Choice) => void, onBlur: () => boolean): [Choice, (change: (choice: Choice) => Choice) => void] {
  const [draft, setDraft] = useState(saved);
  const latest = useRef({ draft, save, onBlur });
  const sent = useRef(draft);
  useEffect(() => {
    latest.current = { draft, save, onBlur };
  }, [draft, save, onBlur]);
  useEffect(() => {
    const commit = () => {
      sent.current = latest.current.draft;
      latest.current.save(latest.current.draft);
    };
    const onLeave = () => {
      if (sent.current !== latest.current.draft && latest.current.onBlur()) commit();
    };
    const onHide = () => {
      if (document.visibilityState === 'hidden') commit();
    };
    document.addEventListener('visibilitychange', onHide);
    window.addEventListener('blur', onLeave);
    return () => {
      document.removeEventListener('visibilitychange', onHide);
      window.removeEventListener('blur', onLeave);
      commit();
    };
  }, []);
  return [draft, setDraft];
}

/** Выбор есть, VPN включён, а действовать он не стал. Сразу после переключения — ещё не повод. */
export function useIgnored(now: boolean): boolean {
  const [ignored, setIgnored] = useState(false);
  useEffect(() => {
    const id = setTimeout(
      () => {
        setIgnored(now);
      },
      now ? 3000 : 0,
    );
    return () => {
      clearTimeout(id);
    };
  }, [now]);
  return now && ignored;
}
