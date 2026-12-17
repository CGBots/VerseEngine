/**
 * Déplacement des fenêtres et du menu (joueur comme admin) : on les tire par leur en-tête. Le décalage
 * s'ajoute à la place prévue par la mise en page (`translate`), et ce navigateur s'en souvient.
 * Un double clic sur l'en-tête remet la fenêtre à sa place.
 */
export interface Offset {
  x: number;
  y: number;
}
export interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** Largeur toujours visible et hauteur d'en-tête toujours atteignable. */
export const KEEP_X = 120;
export const KEEP_Y = 48;
/** Mouvement en dessous duquel un appui reste un clic. */
const DRAG_MIN = 4;
/** Menu relâché si près de sa place : il s'y remet. */
const DOCK_SNAP = 24;

/** Décalage ramené dans `area` ; `base` : place de la fenêtre sans décalage. L'en-tête reste attrapable. */
export function clampOffset(o: Offset, base: Box, area: Box): Offset {
  const keep = Math.min(KEEP_X, base.width);
  const minX = area.left - base.left - base.width + keep;
  const maxX = area.left + area.width - base.left - keep;
  const minY = area.top - base.top;
  const maxY = Math.max(minY, area.top + area.height - base.top - KEEP_Y);
  return { x: Math.min(Math.max(o.x, minX), maxX), y: Math.min(Math.max(o.y, minY), maxY) };
}

const storageKey = (key: string) => `ve.window.${key}`;

export function loadOffset(key: string): Offset | null {
  try {
    const v = JSON.parse(localStorage.getItem(storageKey(key)) ?? 'null');
    return v && Number.isFinite(v.x) && Number.isFinite(v.y) ? { x: v.x, y: v.y } : null;
  } catch {
    return null;
  }
}

function saveOffset(key: string, o: Offset | null): void {
  try {
    if (o) localStorage.setItem(storageKey(key), JSON.stringify(o));
    else localStorage.removeItem(storageKey(key));
  } catch {
    // Stockage indisponible : la place ne sera pas retenue.
  }
}

const HANDLE = '.window-header, .dialog > header, .import-header, .profile-banner, .identity, .panel-grip';
const CONTROL = 'button:not(.panel-toggle), a, input, select, textarea, label';

/** Fenêtres affichées : la dernière ouverte ou touchée passe devant les autres. */
const shown = new Set<HTMLElement>();
function raise(el: HTMLElement) {
  if (el.matches('.dialog')) return;
  for (const other of shown) other.toggleAttribute('data-raised', other === el);
}

/** `onFloat` (menu) : le menu quitte sa place, ou y revient. */
function attach(el: HTMLElement, key: string, onFloat?: (floating: boolean) => void): () => void {
  let offset: Offset = loadOffset(key) ?? { x: 0, y: 0 };
  let press: { id: number; x: number; y: number; from: Offset; base: Box; area: Box; moved: boolean } | null = null;

  const paint = () => {
    el.style.translate = offset.x || offset.y ? `${offset.x}px ${offset.y}px` : '';
  };
  const measure = () => {
    const r = el.getBoundingClientRect();
    const area = (el.offsetParent ?? document.documentElement).getBoundingClientRect();
    const t = el.style.translate.split(' ').map(parseFloat);
    return { base: { left: r.left - (t[0] || 0), top: r.top - (t[1] || 0), width: r.width, height: r.height }, area };
  };
  // Place retenue ramenée à l'écran (carte plus petite, contenu plus haut), sans l'oublier.
  const fit = () => {
    if (press) return;
    const wanted = loadOffset(key) ?? { x: 0, y: 0 };
    if (!wanted.x && !wanted.y) {
      offset = wanted;
      return paint();
    }
    const { base, area } = measure();
    offset = clampOffset(wanted, base, area);
    paint();
  };
  const reset = () => {
    offset = { x: 0, y: 0 };
    saveOffset(key, null);
    paint();
    onFloat?.(false);
  };
  const handle = (e: Event) => {
    const target = e.target as Element;
    return !target.closest(CONTROL) && target.closest(HANDLE)?.closest('[data-movable]') === el;
  };
  const onDown = (e: PointerEvent) => {
    raise(el);
    if (e.button !== 0 || !handle(e)) return;
    const { base, area } = measure();
    press = { id: e.pointerId, x: e.clientX, y: e.clientY, from: offset, base, area, moved: false };
  };
  const onMove = (e: PointerEvent) => {
    if (!press || press.id !== e.pointerId) return;
    const dx = e.clientX - press.x;
    const dy = e.clientY - press.y;
    if (!press.moved) {
      if (Math.hypot(dx, dy) < DRAG_MIN) return;
      press.moved = true;
      el.setPointerCapture(e.pointerId);
      el.setAttribute('data-moving', '');
      onFloat?.(true);
    }
    offset = clampOffset({ x: press.from.x + dx, y: press.from.y + dy }, press.base, press.area);
    paint();
  };
  const onUp = (e: PointerEvent) => {
    if (!press || press.id !== e.pointerId) return;
    const moved = press.moved;
    press = null;
    if (!moved) return;
    el.removeAttribute('data-moving');
    // Le relâchement ne compte pas comme un clic (en-tête du voyage : replier).
    const swallow = (c: Event) => {
      c.stopPropagation();
      c.preventDefault();
    };
    el.addEventListener('click', swallow, { capture: true, once: true });
    window.setTimeout(() => el.removeEventListener('click', swallow, { capture: true }), 0);
    if (onFloat && Math.abs(offset.x) < DOCK_SNAP && Math.abs(offset.y) < DOCK_SNAP) return reset();
    saveOffset(key, offset);
  };
  // Au doigt, le navigateur capture d'office le toucher sur l'élément touché (le titre de
  // l'en-tête) ; quand la fenêtre prend la capture, ce titre la perd, et cet évènement remonte
  // jusqu'ici. Seule la perte de capture de la fenêtre elle-même termine le glisser.
  const onLost = (e: PointerEvent) => {
    if (e.target === el) onUp(e);
  };
  const onDouble = (e: Event) => {
    if (handle(e)) reset();
  };

  el.dataset.movable = key;
  shown.add(el);
  raise(el);
  fit();
  const ro = new ResizeObserver(fit);
  ro.observe(el);
  if (el.offsetParent) ro.observe(el.offsetParent);
  el.addEventListener('pointerdown', onDown);
  el.addEventListener('pointermove', onMove);
  el.addEventListener('pointerup', onUp);
  el.addEventListener('pointercancel', onUp);
  el.addEventListener('lostpointercapture', onLost);
  el.addEventListener('dblclick', onDouble);
  return () => {
    ro.disconnect();
    shown.delete(el);
    el.removeEventListener('pointerdown', onDown);
    el.removeEventListener('pointermove', onMove);
    el.removeEventListener('pointerup', onUp);
    el.removeEventListener('pointercancel', onUp);
    el.removeEventListener('lostpointercapture', onLost);
    el.removeEventListener('dblclick', onDouble);
  };
}

const refs = new Map<string, (el: HTMLElement | null) => (() => void) | undefined>();

/** `ref` d'une fenêtre déplaçable ; `key` identifie sa place retenue (même fonction à chaque rendu). */
export function movable(key: string, onFloat?: (floating: boolean) => void) {
  let ref = refs.get(key);
  if (!ref) refs.set(key, (ref = (el) => (el ? attach(el, key, onFloat) : undefined)));
  return ref;
}
