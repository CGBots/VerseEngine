// Glisser une fenêtre au doigt sur un écran de téléphone, avec de vrais évènements tactiles (CDP) :
// au doigt, le navigateur capture le toucher sur l'élément touché, ce qu'une souris ne fait pas.
// La fenêtre doit suivre tout le geste (avant correction : elle s'arrêtait après 4 px).
// Page compilée : voir e2e/map-perf.cjs. node e2e/window-touch.cjs <dossier .ftl> <carte.json> <url> <libellé>
const { chromium, devices } = require('playwright');
const fs = require('fs');
const path = require('path');
const [ftlDir, mapFile, url, label] = process.argv.slice(2);
const now = Math.floor(Date.now() / 1000);
const session = { access_token: 'a', session_token: 't', expires_in: 3600, user: { id: '42', username: 't', global_name: 'T', avatar: null }, guild_id: '1', universe: { id: 'u', name: 'U' }, access: 'player', can_import: false, is_creator: false, fog_enabled: false, admin_mode_available: false, universe_clock: { origin: now - 3600, phase_duration_secs: 21600 }, server_time: now };
const location = { kind: 'place', id: '26', name: 'X', source_id: null, destination_id: null, destination_name: null };
const character = { id: 'c', name: 'A', description: '', image_url: null, speed: 5, server_time: now, group_members: ['42'], travel: null, location, stats: [], statuses: [] };
const travel = { location, travel: null, group_members: ['42'], server_time: now, destinations: [{ id: '5', name: 'Monville', distance_km: 12 }] };
(async () => {
  const map = JSON.parse(fs.readFileSync(mapFile, 'utf8'));
  map.server_time = now;
  const browser = await chromium.launch();
  const ctx = await browser.newContext({ ...devices['Galaxy Z Fold 6'] });
  const page = await ctx.newPage();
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
  await page.goto(url);
  await page.waitForSelector('svg.map-2d .map-place', { timeout: 60000 });
  await page.waitForTimeout(1500);
  // Ouvre quelques fenêtres.
  await page.locator('.top-bar button, header button').last().click().catch((e) => console.log('pas de roue', String(e).slice(0, 80)));
  await page.waitForTimeout(600);
  await page.getByRole('button', { name: 'Personnage' }).first().click().catch(() => {});
  await page.waitForTimeout(400);
  await page.getByRole('button', { name: 'Inventaire', exact: true }).first().click({ timeout: 2000 }).catch(() => {});
  await page.waitForTimeout(600);
  const handles = await page.evaluate(() => {
    const sel = '.window-header, .dialog > header, .import-header, .profile-banner, .identity, .panel-grip';
    return [...document.querySelectorAll('[data-movable]')].map((w) => {
      const h = w.querySelector(sel);
      if (!h) return null;
      // Point sur le texte du titre s'il y en a un (cas réel : le doigt sur le titre).
      const t = h.querySelector('h2, h3, span, strong') || h;
      const r = t.getBoundingClientRect();
      return r.width ? { key: w.dataset.movable, x: r.left + Math.min(r.width / 2, 30), y: r.top + r.height / 2 } : null;
    }).filter(Boolean);
  });
  console.log("fenêtres", JSON.stringify(handles), await page.evaluate(() => [...document.querySelectorAll("[data-movable]")].map((w) => w.dataset.movable).join(",")));
  await page.screenshot({ path: path.join(path.dirname(mapFile), 'touch-' + label + '.png') });
  const cdp = await ctx.newCDPSession(page);
  for (const h of handles) {
    const before = await page.evaluate((k) => (document.querySelector(`[data-movable="${k}"]`)?.style.translate ?? 'FERMÉE'), h.key);
    const pt = (x, y) => [{ x, y, id: 1, radiusX: 5, radiusY: 5, force: 1 }];
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: pt(h.x, h.y) });
    for (let i = 1; i <= 20; i++) await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: pt(h.x + i * 4, h.y + i * 6) });
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await page.waitForTimeout(200);
    const after = await page.evaluate((k) => (document.querySelector(`[data-movable="${k}"]`)?.style.translate ?? 'FERMÉE'), h.key);
    console.log(`${label} ${h.key} : doigt déplacé de 80, 120 px → fenêtre « ${before || '0'} » → « ${after || '0'} »`);
  }
  await page.waitForTimeout(1000);
  console.log('après le doigt, 1 s plus tard :', await page.evaluate(() => [...document.querySelectorAll('[data-movable]')].map((w) => w.dataset.movable + ' ' + w.style.translate).join(', ') || 'aucune fenêtre'));
  await page.screenshot({ path: path.join(path.dirname(mapFile), 'touch-fin-' + label + '.png') });
  await browser.close();
})();
