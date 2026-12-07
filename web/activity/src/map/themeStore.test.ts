import { describe, expect, it } from 'vitest';
import { readStoredTheme } from './themeStore';

const store = (values: Record<string, string>) => ({ getItem: (k: string) => values[k] ?? null });

describe('readStoredTheme', () => {
  it('reads the chosen style, or migrates the old parchment toggle', () => {
    expect(readStoredTheme(store({ 've.map.theme': 'night' }))).toBe('night');
    expect(readStoredTheme(store({ 've.map.parchment': '1' }))).toBe('ancient');
    expect(readStoredTheme(store({ 've.map.theme': 'default' }))).toBe('default');
    expect(readStoredTheme(store({ 've.map.theme': 'nope' }))).toBe('discord');
    expect(readStoredTheme(null)).toBe('discord');
    expect(readStoredTheme({ getItem: () => { throw new Error('blocked'); } })).toBe('discord');
  });
});
