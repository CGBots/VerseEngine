// Mesure du rendu de la carte 2D : chargement, déplacement (glisser) et zoom (molette), temps par
// image et part du script, du style et de la mise en page. API simulée, carte au format client.
// Page compilée en production (le mode développement de React fausse les mesures) :
//   OUT=<dossier> npx vite build --config harness.vite.config.mjs   (puis servir <dossier>)
// node e2e/map-perf.cjs <dossier .ftl> <carte.json> <url de app-harness.html> <libellé>
// Une carte au format client : test `vector_from_a_real_map` (MAP_DUMP_FILE) complété des lieux et
// des routes du plan d'import (`a_real_map_preview_fixture_is_written`).
// FRAMES=1 : affiche aussi le temps de chaque image de la molette.
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const [ftlDir, mapFile, url, label] = process.argv.slice(2);
const now = Math.floor(Date.now() / 1000);
const session = { access_token: 'a', session_token: 't', expires_in: 3600, user: { id: '42', username: 't', global_name: 'T', avatar: null }, guild_id: '1', universe: { id: 'u', name: 'U' }, access: 'player', can_import: false, is_creator: false, fog_enabled: false, admin_mode_available: false, universe_clock: { origin: now - 3600, phase_duration_secs: 21600 }, server_time: now };
const location = { kind: 'place', id: '26', name: 'X', source_id: null, destination_id: null, destination_name: null };
const character = { id: 'c', name: 'A', description: '', image_url: null, speed: 5, server_time: now, group_members: ['42'], travel: null, location, stats: [], statuses: [] };
const travel = { location, travel: null, group_members: ['42'], server_time: now, destinations: [] };
const stats = (a) => { a = [...a].sort((x, y) => x - y); const avg = a.reduce((s, x) => s + x, 0) / a.length; return `moy ${avg.toFixed(1)} ms, p95 ${a[Math.floor(a.length * 0.95)].toFixed(1)} ms, max ${a[a.length - 1].toFixed(1)} ms`; };
(async () => {
  const map = JSON.parse(fs.readFileSync(mapFile, 'utf8'));
  map.server_time = now;
  const browser = await chromium.launch({ args: ['--use-gl=swiftshader', '--enable-unsafe-swiftshader'] });
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  page.on('pageerror', (e) => console.log('erreur', String(e).slice(0, 200)));
  await page.route('**/api/**', (route) => {
    const p = new URL(route.request().url()).pathname;
    const json = (b, s = 200) => route.fulfill({ status: s, contentType: 'application/json', body: JSON.stringify(b) });
    if (p.startsWith('/api/i18n/')) return route.fulfill({ status: 200, contentType: 'text/plain', body: fs.readFileSync(path.join(ftlDir, 'fr.ftl'), 'utf8') });
    if (p === '/api/auth/token') return json(session);
    if (p === '/api/me/character') return json(character);
    if (p === '/api/me/travel') return json(travel);
    if (p === '/api/map') return json(map);
    return json({ error: 'activity__route_not_found' }, 404);
  });
  const t0 = Date.now();
  await page.goto(url);
  await page.waitForSelector('svg.map-2d .map-place', { timeout: 60000 });
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  const load = Date.now() - t0;
  await page.waitForTimeout(1500);
  const nodes = await page.evaluate(() => document.querySelectorAll('svg.map-2d *').length);
  // Un geste = une suite d'évènements, un par image ; on mesure le temps entre deux images.
  const gesture = (kind) => page.evaluate(async (kind) => {
    const svg = document.querySelector('svg.map-2d');
    const r = svg.getBoundingClientRect();
    const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
    const frame = () => new Promise((res) => requestAnimationFrame(res));
    const times = [];
    await frame();
    let last = performance.now();
    if (kind === 'pan') svg.dispatchEvent(new PointerEvent('pointerdown', { pointerId: 1, clientX: cx, clientY: cy, bubbles: true }));
    for (let i = 0; i < 60; i++) {
      if (kind === 'pan') {
        const a = (i / 60) * Math.PI * 2;
        svg.dispatchEvent(new PointerEvent('pointermove', { pointerId: 1, clientX: cx + Math.cos(a) * 150, clientY: cy + Math.sin(a) * 100, bubbles: true }));
      } else {
        svg.dispatchEvent(new WheelEvent('wheel', { deltaY: i < 30 ? -100 : 100, clientX: cx + 100, clientY: cy, bubbles: true }));
      }
      await frame();
      const t = performance.now();
      times.push(t - last);
      last = t;
    }
    if (kind === 'pan') svg.dispatchEvent(new PointerEvent('pointerup', { pointerId: 1, bubbles: true }));
    return times;
  }, kind);
  const zoomIn = async () => page.evaluate(async () => {
    const svg = document.querySelector('svg.map-2d');
    const r = svg.getBoundingClientRect();
    for (let i = 0; i < 12; i++) { svg.dispatchEvent(new WheelEvent('wheel', { deltaY: -100, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2, bubbles: true })); await new Promise((res) => requestAnimationFrame(res)); }
  });
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Performance.enable');
  const metrics = async () => Object.fromEntries((await cdp.send('Performance.getMetrics')).metrics.map((m) => [m.name, m.value]));
  const split = async (fn) => {
    const a = await metrics();
    const r = await fn();
    const b = await metrics();
    const d = (k) => ((b[k] - a[k]) * 1000).toFixed(0);
    return [r, `script ${d('ScriptDuration')} ms, style ${d('RecalcStyleDuration')} ms, layout ${d('LayoutDuration')} ms, tâches ${d('TaskDuration')} ms`];
  };
  const [pan, panSplit] = await split(() => gesture('pan'));
  const [zoom, zoomSplit] = await split(() => gesture('zoom'));
  await zoomIn();
  await page.waitForTimeout(500);
  const panNear = await gesture('pan');
  console.log(`${label} : chargement ${load} ms, ${nodes} éléments SVG`);
  console.log(`  glisser (carte entière) : ${stats(pan)} — ${panSplit}`);
  console.log(`  molette               : ${stats(zoom)} — ${zoomSplit}`);
  if (process.env.FRAMES) console.log(zoom.map((x) => x.toFixed(0)).join(" "));
  console.log(`  glisser (zoomé)       : ${stats(panNear)}`);
  await page.screenshot({ path: path.join(path.dirname(mapFile), `${label}.png`) });
  await browser.close();
})();
