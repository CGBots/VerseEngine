import { describe, expect, it } from 'vitest';
import { BOOT_START, barTarget, bootTextKey, type BootProgress } from './bootProgress';
import { bootTranslator } from './bootText';

const ORDER: BootProgress[] = [
  { step: 'discord' },
  { step: 'authorize' },
  { step: 'session' },
  { step: 'texts' },
  { step: 'universe', done: 0, total: 8 },
  { step: 'universe', done: 3, total: 8 },
  { step: 'universe', done: 7, total: 8 },
  { step: 'universe', done: 8, total: 8 },
  { step: 'done' },
];

describe('barTarget', () => {
  it('only moves forward, from the pre-script bar to full', () => {
    const values = ORDER.map(barTarget);
    expect(values[0]).toBeGreaterThan(BOOT_START);
    for (let i = 1; i < values.length; i++) expect(values[i]).toBeGreaterThanOrEqual(values[i - 1]);
    expect(values.at(-1)).toBe(1);
  });

  it('never reaches the end of a step before it is over', () => {
    expect(barTarget({ step: 'session' })).toBeLessThan(barTarget({ step: 'texts' }));
    expect(barTarget({ step: 'universe', done: 7, total: 8 })).toBeLessThan(1);
  });

  it('ignores out-of-range counts', () => {
    expect(barTarget({ step: 'universe', done: 12, total: 8 })).toBe(1);
    expect(barTarget({ step: 'universe', done: -1, total: 8 })).toBe(barTarget({ step: 'universe', done: 0, total: 8 }));
  });
});

describe('bootTextKey', () => {
  it('has a built-in text for every step shown before translations load', () => {
    const t = bootTranslator('fr');
    const generic = t('activity__unknown');
    for (const p of ORDER) expect(t(bootTextKey(p.step))).not.toBe(generic);
  });
});
