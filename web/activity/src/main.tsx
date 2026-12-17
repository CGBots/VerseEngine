import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';
import { AppBoundary } from './components/AppBoundary';
import { installGlobalErrorReporting } from './errorReport';
import { live } from './liveUpdate';
import './styles.css';
import './themes.css';

const state = live();
if (!state.errorsHooked) {
  installGlobalErrorReporting();
  state.errorsHooked = true;
}

const container = document.getElementById('root')!;
// Écran de démarrage d'`index.html`, remis pendant une mise à jour sur place (`liveUpdate.ts`).
state.bootHtml ??= container.innerHTML;
state.entry = new URL(import.meta.url).pathname;

function mount() {
  state.root?.unmount();
  const root = createRoot(container);
  root.render(
    <StrictMode>
      <AppBoundary>
        <App />
      </AppBoundary>
    </StrictMode>,
  );
  state.root = root;
}
state.remount = mount;
mount();
