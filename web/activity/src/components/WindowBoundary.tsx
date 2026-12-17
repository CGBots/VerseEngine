import { Component, type ReactNode } from 'react';
import type { Translator } from '../i18n';
import { reportError } from '../errorReport';
import { isStaleChunk, liveReload } from '../liveUpdate';

/**
 * Filet de sécurité d'une fenêtre chargée à la demande : si son code ne se charge pas (front
 * reconstruit pendant que l'activité était ouverte, réseau coupé) ou si elle plante, seule la
 * fenêtre est remplacée par un message, au lieu d'emporter toute l'activité.
 */
export class WindowBoundary extends Component<{ t: Translator; onClose: () => void; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch(error: unknown, info: { componentStack?: string | null }) {
    // Fichier de la fenêtre supprimé par un nouveau build : la nouvelle version se charge seule.
    if (isStaleChunk(error)) return void liveReload();
    reportError(error, info.componentStack);
  }

  render() {
    const { t, onClose, children } = this.props;
    if (!this.state.failed) return children;
    return (
      <div className="admin-window floating-window window-failed" role="alert">
        <p>{t('activity_ui__window_failed')}</p>
        <div className="row">
          <button type="button" onClick={() => void liveReload()}>{t('activity_ui__window_reload')}</button>
          <button type="button" className="secondary" onClick={() => { this.setState({ failed: false }); onClose(); }}>{t('activity_ui__close')}</button>
        </div>
      </div>
    );
  }
}
