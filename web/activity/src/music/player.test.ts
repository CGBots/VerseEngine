import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FADE_MS, KEEP_DELAY_MS, MusicPlayer, RETRY_MS, type AudioLike, type PlayerState } from './player';

class FakeAudio implements AudioLike {
  src = '';
  volume = 1;
  currentTime = 0;
  playing = false;
  allowed = true;
  private listeners: Record<string, (() => void)[]> = {};
  play(): Promise<void> {
    if (!this.allowed) return Promise.reject(new DOMException('blocked', 'NotAllowedError'));
    this.playing = true;
    return Promise.resolve();
  }
  pause(): void {
    this.playing = false;
  }
  addEventListener(type: string, l: () => void): void {
    (this.listeners[type] ??= []).push(l);
  }
  emit(type: string): void {
    for (const l of this.listeners[type] ?? []) l();
  }
}

const flush = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
};

function setup() {
  const audio = new FakeAudio();
  const loaded: string[] = [];
  const revoked: string[] = [];
  const states: PlayerState[] = [];
  const player = new MusicPlayer(
    () => audio,
    async (id) => {
      loaded.push(id);
      if (id === 'gone') throw new Error('404');
      return `blob:${id}`;
    },
    (s) => states.push(s),
    (u) => revoked.push(u),
  );
  player.setSettings({ volume: 1, muted: false });
  return { audio, loaded, revoked, states, player };
}

describe('MusicPlayer', () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it('starts the playlist of the place with a fade-in', async () => {
    const { audio, player, states } = setup();
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 'a', title: 'Taverne', kind: 'file' as const }] });
    await flush();
    expect(audio.src).toBe('blob:a');
    expect(audio.playing).toBe(true);
    expect(audio.volume).toBe(0);
    vi.advanceTimersByTime(FADE_MS);
    expect(audio.volume).toBe(1);
    expect(states.at(-1)).toMatchObject({ title: 'Taverne', blocked: false });
  });

  it('plays SoundCloud tracks through the audio element and exposes their link', async () => {
    const { audio, player, states } = setup();
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 's', title: 'Brume', kind: 'soundcloud' as const, link: 'https://soundcloud.com/a/brume' }] });
    await flush();
    expect(audio.src).toBe('blob:s');
    expect(audio.playing).toBe(true);
    expect(states.at(-1)).toMatchObject({ title: 'Brume', link: 'https://soundcloud.com/a/brume' });
    // Fin du flux : le morceau suivant (ici le même, en boucle) repart.
    audio.emit('ended');
    await flush();
    expect(audio.playing).toBe(true);
  });

  it('chains tracks and loops', async () => {
    const { audio, player } = setup();
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 'a', title: 'A', kind: 'file' as const }, { id: 'b', title: 'B', kind: 'file' as const }] });
    await flush();
    const first = audio.src;
    audio.emit('ended');
    await flush();
    expect(audio.src).not.toBe(first);
    audio.emit('ended');
    await flush();
    expect(['blob:a', 'blob:b']).toContain(audio.src);
  });

  it('fades out then switches when the player moves', async () => {
    const { audio, player, revoked } = setup();
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 'a', title: 'A', kind: 'file' as const }] });
    await flush();
    vi.advanceTimersByTime(FADE_MS);
    player.setPlaylist({ spot: 'road:9', tracks: [{ id: 'r', title: 'Route', kind: 'file' as const }] });
    vi.advanceTimersByTime(FADE_MS / 2);
    expect(audio.src).toBe('blob:a');
    expect(audio.volume).toBeGreaterThan(0);
    expect(audio.volume).toBeLessThan(1);
    vi.advanceTimersByTime(FADE_MS / 2 + 100);
    await flush();
    expect(audio.src).toBe('blob:r');
    expect(revoked).toContain('blob:a');
  });

  it('does not cut to the new music when the same place is sent again during the fade-out', async () => {
    const { audio, player } = setup();
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 'a', title: 'A', kind: 'file' as const }] });
    await flush();
    vi.advanceTimersByTime(FADE_MS);
    const road = { spot: 'road:9', tracks: [{ id: 'r', title: 'Route', kind: 'file' as const }, { id: 's', title: 'Route 2', kind: 'file' as const }] };
    player.setPlaylist(road);
    vi.advanceTimersByTime(FADE_MS / 4);
    // Départ en voyage : l'activité redemande la musique, même route.
    player.setPlaylist(road);
    await flush();
    expect(audio.src).toBe('blob:a');
    // La fin du morceau pendant le fondu n'avance pas non plus vers la nouvelle musique.
    audio.emit('ended');
    await flush();
    expect(audio.src).toBe('blob:a');
    vi.advanceTimersByTime(FADE_MS);
    await flush();
    expect(['blob:r', 'blob:s']).toContain(audio.src);
    expect(audio.volume).toBe(0);
    vi.advanceTimersByTime(FADE_MS);
    expect(audio.volume).toBe(1);
  });

  it('goes silent where there is no music', async () => {
    const { audio, player, states } = setup();
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 'a', title: 'A', kind: 'file' as const }] });
    await flush();
    player.setPlaylist({ spot: 'place:2', tracks: [] });
    vi.advanceTimersByTime(FADE_MS + 100);
    await flush();
    expect(audio.playing).toBe(false);
    expect(states.at(-1)?.title).toBeNull();
  });

  it('keeps playing when the library changes but the track stays', async () => {
    const { audio, player } = setup();
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 'a', title: 'A', kind: 'file' as const }] });
    await flush();
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 'a', title: 'A', kind: 'file' as const }, { id: 'b', title: 'B', kind: 'file' as const }] });
    await flush();
    expect(audio.src).toBe('blob:a');
  });

  it('skips a track that cannot be loaded, without looping forever', async () => {
    const { audio, player, states } = setup();
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 'gone', title: 'X', kind: 'file' as const }, { id: 'a', title: 'A', kind: 'file' as const }] });
    await flush();
    await flush();
    expect(audio.src).toBe('blob:a');
    player.setPlaylist({ spot: 'place:2', tracks: [{ id: 'gone', title: 'X', kind: 'file' as const }] });
    vi.advanceTimersByTime(FADE_MS + 100);
    await flush();
    await flush();
    expect(states.at(-1)?.title).toBeNull();
  });

  it('reports a blocked autoplay, and unlocks on a user gesture', async () => {
    const { audio, player, states } = setup();
    audio.allowed = false;
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 'a', title: 'A', kind: 'file' as const }] });
    await flush();
    expect(states.at(-1)?.blocked).toBe(true);
    audio.allowed = true;
    player.unlock();
    await flush();
    expect(states.at(-1)?.blocked).toBe(false);
  });

  it('mutes without stopping', async () => {
    const { audio, player } = setup();
    player.setPlaylist({ spot: 'place:1', tracks: [{ id: 'a', title: 'A', kind: 'file' as const }] });
    await flush();
    vi.advanceTimersByTime(FADE_MS);
    player.setSettings({ volume: 1, muted: true });
    expect(audio.volume).toBe(0);
    expect(audio.playing).toBe(true);
  });

  it('skips track kinds it does not know (removed YouTube videos)', async () => {
    const { audio, player, states } = setup();
    const old = { id: 'v', title: 'Vidéo', kind: 'youtube' } as unknown as { id: string; title: string; kind: 'file' };
    player.setPlaylist({ spot: 'place:1', tracks: [old, { id: 'f', title: 'Fichier', kind: 'file' as const }] });
    await flush();
    expect(audio.src).toBe('blob:f');
    expect(states.at(-1)?.title).toBe('Fichier');
  });

  describe('when the server goes away', () => {
    const A = { id: 'a', title: 'A', kind: 'file' as const };
    const B = { id: 'b', title: 'B', kind: 'file' as const };
    const S = { id: 's', title: 'S', kind: 'soundcloud' as const };
    function outageSetup(tooBig = false) {
      const audio = new FakeAudio();
      const states: PlayerState[] = [];
      const net = { down: false, n: 0, kept: [] as string[] };
      const player = new MusicPlayer(
        () => audio,
        async (id) => {
          if (net.down) throw new Error('down');
          return `/stream/${id}/${++net.n}`;
        },
        (s) => states.push(s),
        () => undefined,
        async (url) => {
          if (net.down) throw new Error('down');
          if (tooBig) return null;
          const blob = `blob:${url.split('/')[2]}`;
          net.kept.push(blob);
          return blob;
        },
        () => net.down,
      );
      player.setSettings({ volume: 1, muted: false });
      return { audio, states, net, player };
    }

    it('resumes where it stopped with a new address', async () => {
      const { audio, player, states } = outageSetup(true);
      player.setPlaylist({ spot: 'place:1', tracks: [A] });
      await flush();
      const before = audio.src;
      audio.currentTime = 42;
      audio.emit('error');
      await flush();
      expect(audio.src).toMatch(/^\/stream\/a\//);
      expect(audio.src).not.toBe(before);
      expect(audio.currentTime).toBe(42);
      expect(states.at(-1)?.title).toBe('A');
    });

    it('keeps its title (and the mute button) and retries until the server is back', async () => {
      const { audio, player, states, net } = outageSetup(true);
      player.setPlaylist({ spot: 'place:1', tracks: [A] });
      await flush();
      vi.advanceTimersByTime(FADE_MS);
      const before = audio.src;
      audio.currentTime = 42;
      net.down = true;
      audio.emit('error');
      await flush();
      for (let i = 0; i < 5; i++) {
        vi.advanceTimersByTime(RETRY_MS);
        await flush();
      }
      expect(audio.src).toBe(before);
      expect(states.at(-1)?.title).toBe('A');
      net.down = false;
      vi.advanceTimersByTime(RETRY_MS);
      await flush();
      expect(audio.src).not.toBe(before);
      expect(audio.currentTime).toBe(42);
    });

    it('keeps files ahead and plays them, in turn, without the server', async () => {
      const { audio, player, net } = outageSetup();
      player.setPlaylist({ spot: 'place:1', tracks: [A, B] });
      await flush();
      vi.advanceTimersByTime(KEEP_DELAY_MS);
      await flush();
      await flush();
      expect([...net.kept].sort()).toEqual(['blob:a', 'blob:b']);
      net.down = true;
      const played: string[] = [];
      for (let i = 0; i < 6; i++) {
        audio.emit('ended');
        await flush();
        played.push(audio.src);
        vi.advanceTimersByTime(FADE_MS + KEEP_DELAY_MS);
        await flush();
      }
      expect(new Set(played)).toEqual(new Set(['blob:a', 'blob:b']));
      expect(audio.playing).toBe(true);
      expect(audio.volume).toBe(1);
    });

    it('switches to its kept copy at the same position', async () => {
      const { audio, player, net } = outageSetup();
      player.setPlaylist({ spot: 'place:1', tracks: [A] });
      await flush();
      vi.advanceTimersByTime(KEEP_DELAY_MS);
      await flush();
      await flush();
      net.down = true;
      audio.currentTime = 12;
      audio.emit('error');
      await flush();
      expect(audio.src).toBe('blob:a');
      expect(audio.currentTime).toBe(12);
    });

    it('never keeps SoundCloud tracks', async () => {
      const { player, net } = outageSetup();
      player.setPlaylist({ spot: 'place:1', tracks: [S] });
      await flush();
      vi.advanceTimersByTime(KEEP_DELAY_MS);
      await flush();
      expect(net.kept).toEqual([]);
    });

    it('gives up on a broken file instead of looping', async () => {
      const { audio, player, states } = outageSetup(true);
      player.setPlaylist({ spot: 'place:1', tracks: [A] });
      await flush();
      for (let i = 0; i < 12; i++) {
        audio.emit('error');
        await flush();
      }
      expect(states.at(-1)?.title).toBeNull();
    });
  });
});
