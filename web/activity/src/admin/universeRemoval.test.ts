import { describe, expect, it } from 'vitest';
import { resultText } from './UniverseRemoval';

const texts: Record<string, string> = { 'remove_server__not_empty.message': 'Des lieux restent.', activity_ui__universe_delete_mismatch: 'Nom différent.' };
const t = (key: string) => texts[key] ?? key;

describe('resultText', () => {
  it('shows the explanation of a bot result', () => {
    expect(resultText(t, 'remove_server__not_empty')).toBe('Des lieux restent.');
  });

  it('falls back to the plain text of activity keys', () => {
    expect(resultText(t, 'activity_ui__universe_delete_mismatch')).toBe('Nom différent.');
  });
});
