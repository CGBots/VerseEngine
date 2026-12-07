import { describe, expect, it } from 'vitest';
import { MAP_COMPLETE_NOTICE_SECS, shouldShowMapComplete } from './MapCompleteNotice';

describe('shouldShowMapComplete', () => {
  it('shows a recent completion once', () => {
    expect(shouldShowMapComplete(1000, 1010, null)).toBe(true);
    expect(shouldShowMapComplete(1000, 1010, '1000')).toBe(false);
    expect(shouldShowMapComplete(1000, 1010, '999')).toBe(true);
  });
  it('ignores missing or old completions', () => {
    expect(shouldShowMapComplete(null, 1010, null)).toBe(false);
    expect(shouldShowMapComplete(1000, 1000 + MAP_COMPLETE_NOTICE_SECS + 1, null)).toBe(false);
  });
});
