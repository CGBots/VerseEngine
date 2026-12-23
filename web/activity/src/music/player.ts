import { ShuffleQueue } from './shuffle';
import { DEFAULT_SETTINGS, effectiveVolume, type MusicSettings } from './settings';

/** Durée d'un fondu (changement d'endroit). */
export const FADE_MS = 2000;
const FADE_STEP_MS = 50;
/** Fichiers gardés en mémoire (morceau en cours, suivant, précédent). */
const CACHE_SIZE = 3;

/** Panne du serveur : délai entre deux essais, tant que rien n'est gardé à jouer. */
export const RETRY_MS = 3000;
/** Le morceau suivant est téléchargé après ce délai : le morceau en cours passe d'abord. */
export const KEEP_DELAY_MS = 5000;
/** En dessous, une reprise n'a pas avancé : le morceau est illisible. */
const PROGRESS_SECS = 1;

/** Ce que le lecteur utilise d'un élément `<audio>` (remplaçable dans les tests). */
export interface AudioLike {
  src: string;
  volume: number;
  currentTime: number;
  play(): Promise<void>;
  pause(): void;
  addEventListener(type: 'ended' | 'error', listener: () => void): void;
}

export interface PlaylistTrack {
  id: string;
  title: string;
  kind: 'file' | 'soundcloud';
  /** Page du morceau (SoundCloud). */
  link?: string;
}

export interface PlaylistInput {
  /** Endroit (`place:<id>` ou `road:<id>`) ; `null` : nulle part, silence. */
  spot: string | null;
  tracks: PlaylistTrack[];
}

export interface PlayerState {
  /** Titre en cours ; `null` : rien ne joue. */
  title: string | null;
  /** Page du morceau en cours (SoundCloud) : le titre affiché y renvoie. */
  link?: string | null;
  /** Le navigateur a refusé de lancer le son sans geste de l'utilisateur. */
  blocked: boolean;
}

/**
 * Lecteur de l'activité : joue la playlist de l'endroit du joueur, en aléatoire et en boucle,
 * avec un fondu à chaque changement d'endroit. Tout passe par l'élément audio : `load` renvoie
 * l'adresse de lecture en continu d'un fichier, ou du flux SoundCloud relayé par le bot.
 */
export class MusicPlayer {
  private readonly audio: AudioLike;
  private queue = new ShuffleQueue();
  private tracks = new Map<string, PlaylistTrack>();
  private all: PlaylistTrack[] = [];
  private spot: string | null = null;
  private current: string | null = null;
  private settings: MusicSettings = DEFAULT_SETTINGS;
  private fade = 0;
  private fadeTimer: ReturnType<typeof setInterval> | null = null;
  /** Incrémenté à chaque changement d'endroit : les chargements d'avant sont abandonnés. */
  private generation = 0;
  /**
   * Fondu de sortie vers un nouvel endroit en cours : le morceau d'avant finit de s'éteindre, et
   * rien ne le remplace avant la fin du fondu (une playlist renvoyée entre-temps, ou la fin du
   * morceau, couperait sinon net vers la nouvelle musique).
   */
  private leaving = false;
  private cache = new Map<string, Promise<string>>();
  private failures = 0;
  /** Morceaux téléchargés en entier (`blob:`) : ils se jouent même serveur coupé. */
  private kept = new Map<string, string>();
  private keepTimer: ReturnType<typeof setTimeout> | null = null;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  /** Dernière reprise après une coupure : sans progrès depuis, le morceau est abandonné. */
  private resumed: { id: string; at: number } | null = null;
  private state: PlayerState = { title: null, link: null, blocked: false };
  private disposed = false;

  constructor(
    createAudio: () => AudioLike,
    private readonly load: (id: string) => Promise<string>,
    private readonly onState: (s: PlayerState) => void,
    private readonly revoke: (url: string) => void = (u) => URL.revokeObjectURL(u),
    /** Téléchargement d'avance d'un fichier, en `blob:` (`null` : trop gros). */
    private readonly keep: ((url: string) => Promise<string | null>) | null = null,
    /** Erreur passagère (serveur injoignable), par opposition à un morceau supprimé. */
    private readonly outage: (e: unknown) => boolean = () => false,
  ) {
    this.audio = createAudio();
    this.audio.addEventListener('ended', () => {
      this.failures = 0;
      if (this.current && !this.leaving) void this.playNext(this.generation, false);
    });
    this.audio.addEventListener('error', () => {
      if (this.current) void this.recover(this.generation, this.current);
    });
  }

  /**
   * La lecture a été coupée (serveur redémarré, adresse expirée) : le morceau reprend où il en
   * était, avec une nouvelle adresse.
   */
  private async recover(gen: number, id: string): Promise<void> {
    const at = this.audio.currentTime || 0;
    const stuck = this.resumed?.id === id && at < this.resumed.at + PROGRESS_SECS;
    const blob = this.kept.get(id);
    this.forget(id);
    if (at > PROGRESS_SECS) this.failures = 0;
    if (blob && this.audio.src !== blob) return this.listen(gen, id, blob, at);
    if (blob) {
      this.kept.delete(id);
      this.revoke(blob);
    }
    if (stuck) {
      this.resumed = null;
      return this.skip(gen);
    }
    try {
      const url = await this.url(id);
      if (gen !== this.generation || this.disposed || this.current !== id) return;
      this.resumed = { id, at };
      await this.listen(gen, id, url, at);
    } catch (e) {
      if (gen !== this.generation || this.disposed || this.current !== id) return;
      this.missing(gen, id, at, e);
    }
  }

  /** Morceau introuvable pour l'instant : un morceau gardé à la place, sinon nouvel essai plus tard. */
  private missing(gen: number, id: string, at: number, e: unknown): void {
    if (!this.outage(e)) return this.skip(gen);
    const ids = [...this.kept.keys()].filter((k) => this.queue.has(k));
    // Pas deux fois le même de suite, sauf s'il n'y en a pas d'autre.
    const other = ids.find((k) => k !== id && k !== this.current) ?? ids[0];
    if (other) return void this.listen(gen, other, this.kept.get(other)!, 0).then(() => this.unfade(gen));
    this.current = id;
    this.setState({ title: this.tracks.get(id)?.title ?? null, link: this.link(id) });
    if (this.retryTimer) clearTimeout(this.retryTimer);
    this.retryTimer = setTimeout(() => {
      if (gen !== this.generation || this.disposed || this.current !== id) return;
      this.url(id).then(
        (url) => {
          if (gen !== this.generation || this.disposed || this.current !== id) return;
          this.resumed = { id, at };
          void this.listen(gen, id, url, at).then(() => this.unfade(gen));
        },
        (err) => {
          if (gen === this.generation && !this.disposed && this.current === id) this.missing(gen, id, at, err);
        },
      );
    }, RETRY_MS);
  }

  /** Un morceau qui devait entrer en fondu n'a pas pu : celui qui le remplace devient audible. */
  private unfade(gen: number): void {
    if (gen === this.generation && !this.disposed && !this.fadeTimer && this.fade < 1) this.fadeTo(1);
  }

  private link(id: string): string | null {
    const track = this.tracks.get(id);
    return track?.kind === 'soundcloud' ? track.link ?? null : null;
  }

  /** Joue `url` à partir de `at` (secondes). */
  private async listen(gen: number, id: string, url: string, at: number): Promise<void> {
    this.current = id;
    this.audio.src = url;
    if (at > 0) this.audio.currentTime = at;
    this.applyVolume();
    this.setState({ title: this.tracks.get(id)?.title ?? null, link: this.link(id) });
    try {
      await this.audio.play();
      if (gen === this.generation) this.setState({ blocked: false });
    } catch (e) {
      // Source remplacée ou illisible : l'évènement `error` s'en occupe. Seul un refus du
      // navigateur demande un geste du joueur.
      if (gen === this.generation && e instanceof DOMException && e.name === 'NotAllowedError') this.setState({ blocked: true });
    }
  }

  /** Oublie l'adresse d'un morceau (la prochaine demande en prend une neuve). */
  private forget(id: string): void {
    const p = this.cache.get(id);
    this.cache.delete(id);
    p?.then(this.revoke, () => {});
  }

  /** Télécharge d'avance les fichiers à venir, un par un, pour traverser une coupure. */
  private keepAhead(gen: number, ids: string[]): void {
    if (!this.keep) return;
    if (this.keepTimer) clearTimeout(this.keepTimer);
    this.keepTimer = setTimeout(() => void (async () => {
      for (const id of ids) {
        if (gen !== this.generation || this.disposed) return;
        if (this.kept.has(id) || this.tracks.get(id)?.kind !== 'file') continue;
        try {
          const blob = await this.keep!(await this.url(id));
          if (!blob) continue;
          // Déplacement ou morceau passé entre-temps : inutile.
          if (gen !== this.generation || this.disposed || this.kept.has(id)) this.revoke(blob);
          else this.kept.set(id, blob);
        } catch {
          return;
        }
      }
    })(), KEEP_DELAY_MS);
  }

  /** Morceaux jouables ici (types connus seulement). */
  private playable(): string[] {
    return this.all.filter((t) => t.kind === 'file' || t.kind === 'soundcloud').map((t) => t.id);
  }

  setSettings(s: MusicSettings): void {
    this.settings = s;
    this.applyVolume();
  }

  /** Playlist modifiée au même endroit : la file suit, sans pause. */
  private refilter(): void {
    this.queue.setTracks(this.playable());
    if (this.leaving) return;
    if (this.current && !this.queue.has(this.current)) void this.playNext(this.generation, false);
    else if (!this.current && this.queue.size) void this.playNext(this.generation, true);
  }

  /** Nouvelle playlist : fondu vers la nouvelle si l'endroit change, sinon mise à jour en place. */
  setPlaylist(input: PlaylistInput): void {
    if (this.disposed) return;
    for (const t of input.tracks) this.tracks.set(t.id, t);
    this.all = input.tracks;
    this.failures = 0;
    if (input.spot === this.spot) {
      this.refilter();
      if (this.current) this.setState({ title: this.tracks.get(this.current)?.title ?? null });
      return;
    }
    this.spot = input.spot;
    const gen = ++this.generation;
    this.queue = new ShuffleQueue();
    this.queue.setTracks(this.playable());
    this.leaving = true;
    this.fadeTo(0, () => {
      if (gen !== this.generation) return;
      this.leaving = false;
      this.stopCurrent();
      this.prune([]);
      if (this.queue.size) void this.playNext(gen, true);
      else this.setState({ title: null, link: null });
    });
  }

  /** Après un geste de l'utilisateur (bouton « Activer le son ») : nouvel essai. */
  unlock(): void {
    if (!this.current) return;
    this.audio.play().then(() => this.setState({ blocked: false }), () => this.setState({ blocked: true }));
  }

  dispose(): void {
    this.disposed = true;
    this.generation++;
    if (this.fadeTimer) clearInterval(this.fadeTimer);
    if (this.keepTimer) clearTimeout(this.keepTimer);
    this.stopCurrent();
    this.prune([]);
  }

  private stopCurrent(): void {
    if (this.retryTimer) clearTimeout(this.retryTimer);
    this.audio.pause();
    this.current = null;
  }

  private setState(patch: Partial<PlayerState>): void {
    const next = { ...this.state, ...patch };
    if (next.title === this.state.title && next.link === this.state.link && next.blocked === this.state.blocked) return;
    this.state = next;
    this.onState(next);
  }

  private applyVolume(): void {
    const v = effectiveVolume(this.settings, this.fade);
    this.audio.volume = v;
  }

  private fadeTo(target: number, done?: () => void): void {
    if (this.fadeTimer) clearInterval(this.fadeTimer);
    this.fadeTimer = null;
    const step = (FADE_STEP_MS / FADE_MS) * Math.sign(target - this.fade);
    if (step === 0 || !this.current) {
      this.fade = target;
      this.applyVolume();
      done?.();
      return;
    }
    this.fadeTimer = setInterval(() => {
      this.fade = step > 0 ? Math.min(target, this.fade + step) : Math.max(target, this.fade + step);
      this.applyVolume();
      if (this.fade === target) {
        clearInterval(this.fadeTimer!);
        this.fadeTimer = null;
        done?.();
      }
    }, FADE_STEP_MS);
  }

  private url(id: string): Promise<string> {
    let p = this.cache.get(id);
    if (!p) {
      p = this.load(id);
      this.cache.set(id, p);
      p.catch(() => this.cache.delete(id));
    }
    return p;
  }

  /** Libère les fichiers dont on n'a plus besoin. */
  private prune(keep: string[]): void {
    for (const [id, p] of this.cache) {
      if (keep.includes(id)) continue;
      this.cache.delete(id);
      p.then(this.revoke, () => {});
    }
    for (const [id, blob] of this.kept) {
      if (keep.includes(id)) continue;
      this.kept.delete(id);
      this.revoke(blob);
    }
  }

  private async playNext(gen: number, fadeIn: boolean): Promise<void> {
    const id = this.queue.next();
    if (!id || gen !== this.generation || this.disposed) {
      if (!id && gen === this.generation) {
        this.stopCurrent();
        this.setState({ title: null });
      }
      return;
    }
    const previous = this.current;
    let url: string;
    try {
      url = this.kept.get(id) ?? (await this.url(id));
    } catch (e) {
      if (gen !== this.generation || this.disposed) return;
      return this.missing(gen, id, 0, e);
    }
    if (gen !== this.generation || this.disposed) return;
    this.resumed = null;
    if (fadeIn) this.fade = 0;
    await this.listen(gen, id, url, 0);
    if (gen !== this.generation || this.disposed) return;
    if (fadeIn) this.fadeTo(1);
    // Préchargement de l'adresse du suivant ; on garde aussi le précédent.
    const upcoming = this.queue.peek();
    if (upcoming && upcoming !== id) this.url(upcoming).catch(() => {});
    this.prune([id, upcoming, previous].filter((x): x is string => !!x).slice(0, CACHE_SIZE));
    // Le suivant d'abord, puis le morceau en cours (une coupure peut tomber avant sa fin).
    this.keepAhead(gen, [upcoming, id].filter((x): x is string => !!x));
  }

  /** Morceau illisible (supprimé entre-temps…) : on passe au suivant, sans boucler à l'infini. */
  private skip(gen: number): void {
    if (gen !== this.generation) return;
    this.failures += 1;
    if (this.failures > this.queue.size) {
      this.stopCurrent();
      this.setState({ title: null });
      return;
    }
    void this.playNext(gen, this.fade === 0);
  }
}
