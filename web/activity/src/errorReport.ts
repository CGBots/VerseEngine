import { api } from './api';

let sent = 0;

/**
 * Envoie une erreur du navigateur au journal du bot (`/api/client-error`), au plus 10 par
 * chargement de page. Jamais bloquant : un échec d'envoi est ignoré.
 */
export function reportError(error: unknown, componentStack?: string | null): void {
  if (sent >= 10) return;
  sent += 1;
  const e = error instanceof Error ? error : new Error(String(error));
  void api('/client-error', {
    method: 'POST',
    body: JSON.stringify({ message: `${e.name}: ${e.message}`.slice(0, 4000), stack: (e.stack ?? '').slice(0, 4000), component_stack: (componentStack ?? '').slice(0, 4000) }),
  }).catch(() => undefined);
}

/** Erreurs hors de React (promesses rejetées, scripts). */
export function installGlobalErrorReporting(): void {
  window.addEventListener('error', (ev) => reportError(ev.error ?? ev.message));
  window.addEventListener('unhandledrejection', (ev) => reportError(ev.reason));
}
