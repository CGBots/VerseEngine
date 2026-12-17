import * as THREE from 'three';
import { initials } from './player';
import { lerp, SHUTTLE_COLORS, SHUTTLE_GLYPH } from './shuttleMark';
import type { ShuttleKind } from '../shuttle/api';

/** Épingle (pixels du canvas) : largeur, hauteur, rayon et centre de la partie ronde. */
const PIN_W = 128, PIN_H = 176, PIN_R = 56, PIN_CY = 62;
/** Proportions de l'épingle (largeur / hauteur). */
export const PIN_ASPECT = PIN_W / PIN_H;
/** Hauteur, dans l'image de l'épingle (0 en bas), du centre et du bas de sa partie ronde. */
export const PIN_CENTER = 1 - PIN_CY / PIN_H;
export const PIN_ROUND_BOTTOM = 1 - (PIN_CY + PIN_R) / PIN_H;

/** Étiquette de lieu (texte sur fond sombre) dessinée dans un canvas. */
export function labelTexture(text: string): { texture: THREE.CanvasTexture; aspect: number } {
  const font = '600 44px system-ui, -apple-system, "Segoe UI", Roboto, sans-serif';
  const c = document.createElement('canvas');
  const ctx = c.getContext('2d')!;
  ctx.font = font;
  const w = Math.ceil(ctx.measureText(text).width) + 36;
  c.width = w;
  c.height = 64;
  ctx.font = font;
  ctx.fillStyle = 'rgba(20, 21, 24, 0.78)';
  ctx.beginPath();
  ctx.roundRect(0, 4, w, 56, 28);
  ctx.fill();
  ctx.fillStyle = '#f2f3f5';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(text, w / 2, 34);
  const texture = new THREE.CanvasTexture(c);
  texture.colorSpace = THREE.SRGBColorSpace;
  return { texture, aspect: w / 64 };
}

/**
 * Épingle « goutte inversée » avec la photo du joueur dans la partie ronde. La pointe est en bas au
 * centre du canvas (le sprite est ancré sur elle). Sans photo, ou si elle ne charge pas, les
 * initiales du personnage sont affichées. `aboard(k, type)` : à bord d'une navette (`k` de 0 à 1), la
 * pointe se rétracte et l'épingle devient un médaillon comme celui de la navette.
 */
export function pinTexture(pictureUrl: string | null, name: string, onReady: () => void, corner?: string): { texture: THREE.CanvasTexture; aboard: (k: number, kind: ShuttleKind) => void } {
  const W = PIN_W, H = PIN_H, R = PIN_R, CY = PIN_CY;
  let k = 0;
  let kind: ShuttleKind = 'land';
  let picture: HTMLImageElement | null = null;
  const c = document.createElement('canvas');
  c.width = W;
  c.height = H;
  const ctx = c.getContext('2d')!;
  const texture = new THREE.CanvasTexture(c);
  texture.colorSpace = THREE.SRGBColorSpace;

  const drawShape = () => {
    ctx.clearRect(0, 0, W, H);
    ctx.save();
    ctx.shadowColor = 'rgba(0,0,0,0.45)';
    ctx.shadowBlur = 8;
    ctx.shadowOffsetY = 3;
    ctx.fillStyle = '#ed4245';
    ctx.beginPath();
    const tip = lerp(H - 6, CY + R, k);
    const a = Math.asin(Math.min(0.9999, R / (tip - CY)));
    ctx.moveTo(W / 2, tip);
    ctx.lineTo(W / 2 - R * Math.cos(a), CY + R * Math.sin(a));
    ctx.arc(W / 2, CY, R, Math.PI - a, a, false);
    ctx.closePath();
    ctx.fill();
    if (k > 0) {
      ctx.globalAlpha = k;
      ctx.shadowColor = 'transparent';
      ctx.fillStyle = SHUTTLE_COLORS.disc;
      ctx.fill();
      ctx.lineWidth = 5;
      ctx.strokeStyle = SHUTTLE_COLORS.ring;
      ctx.stroke();
    }
    ctx.restore();
  };
  const draw = () => {
    const img = picture;
    drawShape();
    ctx.save();
    ctx.beginPath();
    ctx.arc(W / 2, CY, R - 7, 0, Math.PI * 2);
    ctx.clip();
    if (img) {
      ctx.drawImage(img, W / 2 - (R - 7), CY - (R - 7), (R - 7) * 2, (R - 7) * 2);
    } else {
      ctx.fillStyle = '#5865f2';
      ctx.fillRect(0, 0, W, H);
      ctx.fillStyle = '#fff';
      ctx.font = '700 44px system-ui, sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(initials(name), W / 2, CY + 2);
    }
    ctx.restore();
    if (k > 0) medallion(ctx, W / 2 + R * 0.66, CY + R * 0.7, 24 * k, kind, 4);
    // Nombre de personnes au même endroit, en haut à droite du portrait.
    if (corner) {
      ctx.save();
      ctx.beginPath();
      ctx.arc(W / 2 + R * 0.72, CY - R * 0.72, 20, 0, Math.PI * 2);
      ctx.fillStyle = '#ed4245';
      ctx.fill();
      ctx.lineWidth = 4;
      ctx.strokeStyle = '#141518';
      ctx.stroke();
      ctx.fillStyle = '#fff';
      ctx.font = '700 24px system-ui, sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(corner, W / 2 + R * 0.72, CY - R * 0.72 + 1);
      ctx.restore();
    }
    texture.needsUpdate = true;
    onReady();
  };

  draw();
  if (pictureUrl) {
    const img = new Image();
    // Le CDN Discord répond avec Access-Control-Allow-Origin: * : le canvas reste utilisable par WebGL.
    img.crossOrigin = 'anonymous';
    img.onload = () => {
      picture = img;
      draw();
    };
    img.src = pictureUrl;
  }
  return {
    texture,
    aboard: (value, shuttle) => {
      if (value === k && shuttle === kind) return;
      k = value;
      kind = shuttle;
      draw();
    },
  };
}

/** Médaillon d'une navette : disque sombre, liseré fin, pictogramme. */
function medallion(ctx: CanvasRenderingContext2D, x: number, y: number, r: number, kind: ShuttleKind, line: number): void {
  ctx.save();
  ctx.translate(x, y);
  ctx.beginPath();
  ctx.arc(0, 0, r, 0, Math.PI * 2);
  ctx.fillStyle = SHUTTLE_COLORS.disc;
  ctx.fill();
  ctx.lineWidth = line;
  ctx.strokeStyle = SHUTTLE_COLORS.ring;
  ctx.stroke();
  const size = r * 1.28;
  ctx.scale(size / 24, size / 24);
  ctx.translate(-12, -12);
  ctx.lineWidth = 1.75;
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.strokeStyle = SHUTTLE_COLORS.glyph;
  ctx.stroke(new Path2D(SHUTTLE_GLYPH[kind]));
  ctx.restore();
}

/** Navette en 3D : médaillon seul ; `halo` : on peut y monter. */
export function shuttleTexture(kind: ShuttleKind, halo: boolean): THREE.CanvasTexture {
  const c = document.createElement('canvas');
  c.width = c.height = 128;
  const ctx = c.getContext('2d')!;
  medallion(ctx, 64, 64, 44, kind, 5);
  if (halo) {
    ctx.beginPath();
    ctx.arc(64, 64, 58, 0, Math.PI * 2);
    ctx.globalAlpha = 0.7;
    ctx.lineWidth = 4;
    ctx.strokeStyle = SHUTTLE_COLORS.ring;
    ctx.stroke();
  }
  const texture = new THREE.CanvasTexture(c);
  texture.colorSpace = THREE.SRGBColorSpace;
  return texture;
}
