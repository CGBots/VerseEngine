import { describe, expect, it } from 'vitest';
import { bootTranslator } from './bootText';

describe('bootTranslator', () => {
  it('never shows a raw key', () => {
    expect(bootTranslator('fr-FR')('activity_ui__loading')).toBe("Connexion à l'univers…");
    expect(bootTranslator('en-US')('activity_ui__loading')).toBe('Connecting to the universe…');
    expect(bootTranslator(undefined)('activity__something_else')).not.toContain('activity');
  });
});
