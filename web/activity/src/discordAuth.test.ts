import { describe, expect, it, vi } from 'vitest';

vi.mock('@discord/embedded-app-sdk', () => ({ DiscordSDK: class {} }));

import { alreadyAuthenticated } from './discord';

describe('alreadyAuthenticated', () => {
  it('recognises the SDK "Already authenticated" error only', () => {
    expect(alreadyAuthenticated({ code: 4002, message: 'Already authenticated' })).toBe(true);
    expect(alreadyAuthenticated({ code: 4006, message: 'Not authenticated' })).toBe(false);
    expect(alreadyAuthenticated(new Error('boom'))).toBe(false);
    expect(alreadyAuthenticated(null)).toBe(false);
  });
});
