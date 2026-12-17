import { Component, type ErrorInfo, type ReactNode } from 'react';
import { reportError } from '../errorReport';
import { isStaleChunk, liveReload } from '../liveUpdate';

/**
 * Dernier filet : si l'activité plante, l'erreur est affichée (et envoyée au journal du bot)
 * au lieu d'un écran vide. Les traductions peuvent manquer à ce stade : texte bilingue fixe.
 */
export class AppBoundary extends Component<{ children: ReactNode }, { error: Error | null }> {
  state: { error: Error | null } = { error: null };

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    if (isStaleChunk(error)) return void liveReload();
    reportError(error, info.componentStack);
  }

  render() {
    const { error } = this.state;
    if (!error) return this.props.children;
    return (
      <div className="app-crash" role="alert">
        <h1>Oups — l'activité a rencontré une erreur / The activity hit an error</h1>
        <pre>{`${error.name}: ${error.message}`}</pre>
        <button type="button" onClick={() => void liveReload()}>Recharger / Reload</button>
      </div>
    );
  }
}
