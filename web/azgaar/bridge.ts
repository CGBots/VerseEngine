// VerseEngine : pont entre Azgaar (servi dans un bac à sable) et l'activité Discord qui l'affiche.
// Échanges possibles, toujours à la demande de la fenêtre parente :
// - elle demande la carte, Azgaar répond avec le contenu du `.map` (le même texte que
//   « Enregistrer », relief compris : calculé s'il ne l'a jamais été) ;
// - « Modifier la carte » : elle confie la sauvegarde gardée de l'univers, qu'Azgaar charge comme
//   un fichier ouvert par « Charger », puis répond quand la carte est chargée ;
// - puis elle demande de créer les bourgs des lieux faits à la main (points proposés par le
//   serveur, fonctions d'Azgaar `Burgs.add` / `Burgs.rename`) et de tracer leurs routes
//   (`Routes.create`, ligne directe), marqués comme ceux de l'univers (MAP_EDIT_SPEC.md, M16).
// Rien d'autre n'est lu ni envoyé.

const REQUEST = "verseengine:export-request";
const LOAD = "verseengine:load-request";
const PLACE = "verseengine:place-request";
/** Taille max d'une sauvegarde confiée (celle que le serveur accepte). */
const MAX_LOAD_BYTES = 32 * 1024 * 1024;
/** Bornes d'une demande de placement (le serveur en envoie bien moins). */
const MAX_PLACES = 2000;
const MAX_ROADS = 10000;

interface PlaceRequest {
  places: { place_id: string; name: string; points: [number, number][] }[];
  roads: { channel_id: string; name: string; a: string; b: string }[];
  burgs: Record<string, number>;
}

/** Champs propres à VerseEngine posés sur les bourgs et les routes d'Azgaar (gardés à l'enregistrement). */
type Marked = { verseengine_place?: string; verseengine_road?: string };

const isId = (v: unknown): v is string => typeof v === "string" && /^[0-9]{1,20}$/.test(v);
const isPoint = (p: unknown): p is [number, number] =>
  Array.isArray(p) && p.length === 2 && p.every(v => typeof v === "number" && Number.isFinite(v));

/** Demande de placement bien formée, ou `null`. */
function placeRequest(data: unknown): PlaceRequest | null {
  const d = data as Partial<PlaceRequest> | null;
  if (!d || !Array.isArray(d.places) || !Array.isArray(d.roads) || !d.burgs || typeof d.burgs !== "object") return null;
  if (d.places.length > MAX_PLACES || d.roads.length > MAX_ROADS) return null;
  const placesOk = d.places.every(
    p => p && isId(p.place_id) && typeof p.name === "string" && Array.isArray(p.points) && p.points.length <= 10 && p.points.every(isPoint)
  );
  const roadsOk = d.roads.every(r => r && isId(r.channel_id) && typeof r.name === "string" && isId(r.a) && isId(r.b));
  const burgsOk = Object.entries(d.burgs).every(([k, v]) => isId(k) && Number.isSafeInteger(v));
  return placesOk && roadsOk && burgsOk ? (d as PlaceRequest) : null;
}

/** Crée les bourgs et trace les routes ; retourne lieu → bourg créé, et les lieux non placés. */
async function place(request: PlaceRequest): Promise<{ placed: Record<string, number>; failed: string[] }> {
  const [{ Burgs }, { Routes }, { redrawEmblem }, { Layers }] = await Promise.all([
    import("@/model/political/burgs-generator"),
    import("@/model/economy/routes-generator"),
    import("@/renderers/draw-emblems"),
    import("@/renderers/layers")
  ]);
  const burgOf: Record<string, number> = { ...request.burgs };
  const placed: Record<string, number> = {};
  const failed: string[] = [];
  for (const p of request.places) {
    // Bourg déjà créé pour ce lieu : rien à refaire.
    const existing = pack.burgs.find(b => b && b.i && !b.removed && (b as Marked).verseengine_place === p.place_id);
    if (existing) {
      burgOf[p.place_id] = existing.i!;
      continue;
    }
    let burgId: number | null = null;
    for (const [x, y] of p.points) {
      const before = new Set(pack.routes.map(r => r.i));
      try {
        burgId = Burgs.add(x, y);
      } catch {
        continue; // cellule dans l'eau ou déjà prise : point suivant
      }
      // `Burgs.add` relie le bourg au réseau par un sentier : la carte de l'univers n'en veut pas.
      const added = pack.routes.filter(r => !before.has(r.i)).map(r => r.i);
      if (added.length) Routes.remove(...added);
      break;
    }
    if (burgId === null) {
      failed.push(p.place_id);
      continue;
    }
    if (p.name.trim()) Burgs.rename(burgId, p.name.trim().slice(0, 100));
    (pack.burgs[burgId] as Marked).verseengine_place = p.place_id;
    redrawEmblem("burg", burgId);
    burgOf[p.place_id] = burgId;
    placed[p.place_id] = burgId;
  }
  for (const r of request.roads) {
    if (pack.routes.some(route => (route as Marked).verseengine_road === r.channel_id)) continue;
    const [a, b] = [pack.burgs[burgOf[r.a]], pack.burgs[burgOf[r.b]]];
    if (!a || !b || a.removed || b.removed || a === b) continue;
    try {
      const routeId = Routes.create(
        [
          [a.x, a.y],
          [b.x, b.y]
        ],
        "roads"
      );
      const route = pack.routes.find(route => route.i === routeId);
      if (route) {
        if (r.name.trim()) route.name = r.name.trim().slice(0, 100);
        (route as Marked).verseengine_road = r.channel_id;
      }
    } catch {
      // Route impossible (point hors carte) : la route de l'univers reste hors carte.
    }
  }
  Layers.draw("burgIcons", "labels", "routes");
  return { placed, failed };
}

const embedded = window.parent !== window;

window.addEventListener("message", event => {
  if (!embedded || event.source !== window.parent) return;
  const message = event.data as { type?: unknown; id?: unknown; data?: unknown } | null;
  if (!message || typeof message.id !== "number") return;
  const id = message.id;
  // Réponse à la seule fenêtre qui a demandé, à son origine.
  const reply = (body: Record<string, unknown>) => window.parent.postMessage({ ...body, id }, event.origin || "*");
  if (message.type === REQUEST) {
    import("@/services")
      // `Services.Save` est chargé à la demande : ses fonctions renvoient une promesse.
      .then(async ({ Services }) => {
        // Relief jamais dessiné (calque masqué) : Azgaar ne l'a pas calculé. On le calcule avec son
        // propre générateur, pour qu'il parte dans la sauvegarde (ligne 49) comme s'il était affiché.
        if (!pack.relief?.length) {
          const { Relief } = await import("@/model/physical/relief-generator");
          Relief.generate();
        }
        const data: unknown = await Services.Save.prepareMapData();
        if (typeof data !== "string") throw new Error("map data is not text");
        reply({ type: "verseengine:map", data });
      })
      .catch(error => reply({ type: "verseengine:error", message: String(error) }));
    return;
  }
  if (message.type === PLACE) {
    const request = placeRequest(message.data);
    if (!request) {
      reply({ type: "verseengine:error", message: "invalid placement" });
      return;
    }
    place(request)
      .then(result => reply({ type: "verseengine:placed", ...result }))
      .catch(error => reply({ type: "verseengine:error", message: String(error) }));
    return;
  }
  if (message.type === LOAD) {
    const data = message.data;
    if (!(data instanceof ArrayBuffer) || data.byteLength === 0 || data.byteLength > MAX_LOAD_BYTES) {
      reply({ type: "verseengine:error", message: "invalid map" });
      return;
    }
    // Chargement terminé : Azgaar annonce la carte (« map:generated ») comme après une génération.
    window.addEventListener("map:generated", () => reply({ type: "verseengine:loaded" }), { once: true });
    import("@/services")
      .then(({ Services }) => Services.Load.uploadMap(new Blob([data])))
      .catch(error => reply({ type: "verseengine:error", message: String(error) }));
  }
});

// Prévient l'activité qu'une carte est prête (génération ou chargement terminé).
window.addEventListener("map:generated", () => {
  if (embedded) window.parent.postMessage({ type: "verseengine:ready" }, "*");
});
