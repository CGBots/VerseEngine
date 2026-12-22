import { afterEach, expect, it, vi } from 'vitest';
import { webglAvailable } from './geometry';

afterEach(() => vi.unstubAllGlobals());

it('le test WebGL ne crée qu’un contexte, et le rend', () => {
  const loseContext = vi.fn();
  const createElement = vi.fn(() => ({ getContext: () => ({ getExtension: () => ({ loseContext }) }) }));
  vi.stubGlobal('document', { createElement });
  for (let i = 0; i < 20; i++) expect(webglAvailable()).toBe(true);
  expect(createElement).toHaveBeenCalledTimes(1);
  expect(loseContext).toHaveBeenCalledTimes(1);
});
