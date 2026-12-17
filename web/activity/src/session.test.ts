import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError, isOutage, RENEW_TIMEOUT_MS, setSessionRenewal, setSessionToken } from './api';

const answer = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });

describe('session lost by the server', () => {
  let valid = 'new';
  const calls: string[] = [];
  beforeEach(() => {
    calls.length = 0;
    valid = 'new';
    setSessionToken('old');
    vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
      const token = new Headers(init.headers).get('Authorization');
      calls.push(`${url} ${token}`);
      return token === `Bearer ${valid}` ? answer(200, { ok: 1 }) : answer(401, { error: 'activity__unauthorized' });
    });
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    setSessionRenewal(null);
    setSessionToken(null);
  });

  it('is renewed once for several requests, which are sent again', async () => {
    const renew = vi.fn(async () => setSessionToken('new'));
    setSessionRenewal(renew);
    expect(await Promise.all([api('/a'), api('/b')])).toEqual([{ ok: 1 }, { ok: 1 }]);
    expect(renew).toHaveBeenCalledTimes(1);
  });

  it('stays refused when it cannot be renewed, without asking again at once', async () => {
    const renew = vi.fn(async () => { throw new Error('down'); });
    setSessionRenewal(renew);
    await expect(api('/a')).rejects.toMatchObject({ status: 401 });
    await expect(api('/a')).rejects.toMatchObject({ status: 401 });
    expect(renew).toHaveBeenCalledTimes(1);
  });

  it('does not wait forever for Discord', async () => {
    vi.useFakeTimers();
    setSessionRenewal(() => new Promise(() => undefined));
    const call = expect(api('/a')).rejects.toMatchObject({ status: 401 });
    await vi.advanceTimersByTimeAsync(RENEW_TIMEOUT_MS);
    await call;
    vi.useRealTimers();
  });

  it('does not loop when the new session is refused too', async () => {
    valid = 'other';
    setSessionRenewal(async () => setSessionToken('new'));
    await expect(api('/a')).rejects.toMatchObject({ status: 401 });
    expect(calls).toHaveLength(2);
  });
});

describe('isOutage', () => {
  it('tells a passing failure from a real answer', () => {
    expect(isOutage(new TypeError('Failed to fetch'))).toBe(true);
    expect(isOutage(new ApiError(502, 'x'))).toBe(true);
    expect(isOutage(new ApiError(404, 'x'))).toBe(false);
    expect(isOutage(new ApiError(403, 'x'))).toBe(false);
  });
});
