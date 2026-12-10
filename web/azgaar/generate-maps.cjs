// Génère des cartes Azgaar de test (une par graine) avec l'Azgaar intégré de l'activité locale
// (http://127.0.0.1:6767/azgaar/), pour le diagnostic `partition_survey` (PARTITION_SPEC.md § 6).
// Aucun univers n'est créé : on ne fait qu'enregistrer les `.map`.
// Usage (Playwright dans Docker, réseau de l'hôte) :
//   docker run --rm --network host -v <dossier de ce script>:/gen -v <sortie>:/maps \
//     mcr.microsoft.com/playwright:v1.65.1-noble node /gen/generate-maps.cjs /maps 2001 2002 …
// (le module `playwright` doit être accessible, par exemple via NODE_PATH).
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const [, , out, ...seeds] = process.argv;
const BASE = 'http://127.0.0.1:6767';
(async () => {
  const browser = await chromium.launch({ args: ['--use-gl=swiftshader', '--enable-unsafe-swiftshader'] });
  for (const seed of seeds) {
    const page = await browser.newPage({ viewport: { width: 1400, height: 850 } });
    await page.route(BASE + '/__gen.html', (r) =>
      r.fulfill({ contentType: 'text/html', body: `<!doctype html><body style="margin:0"><iframe id="f" style="width:1400px;height:850px;border:0" src="/azgaar/index.html?seed=${seed}"></iframe><script>
        window.result = new Promise((resolve, reject) => {
          const f = document.getElementById('f');
          let asked = false;
          addEventListener('message', (e) => {
            const d = e.data || {};
            if (d.type === 'verseengine:ready' && !asked) { asked = true; f.contentWindow.postMessage({ type: 'verseengine:export-request', id: 1 }, '*'); }
            if (d.type === 'verseengine:map') resolve(d.data);
            if (d.type === 'verseengine:error') reject(d.message);
          });
          setTimeout(() => reject('timeout'), 120000);
        });
      </script></body>` })
    );
    const t0 = Date.now();
    try {
      await page.goto(BASE + '/__gen.html');
      const data = await page.evaluate(() => window.result);
      fs.writeFileSync(path.join(out, `seed-${seed}.map`), data);
      console.log(`seed ${seed}: ${data.length} octets, ${Date.now() - t0} ms`);
    } catch (e) {
      console.log(`seed ${seed}: échec ${String(e).slice(0, 120)}`);
    }
    await page.close();
  }
  await browser.close();
})();
