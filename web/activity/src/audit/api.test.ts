import { describe, expect, it } from 'vitest';
import { auditQuery } from './api';

describe('auditQuery', () => {
  it('keeps only the filters that are set', () => {
    expect(auditQuery({})).toBe('');
    expect(auditQuery({ joueur: '42', type: '', depuis: '7j' })).toBe('?joueur=42&depuis=7j');
    expect(auditQuery({ lieu: '9' }, 2, 1000)).toBe('?lieu=9&page=2&jusqu=1000');
  });
});
