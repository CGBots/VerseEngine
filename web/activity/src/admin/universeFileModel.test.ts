import { describe, expect, it } from 'vitest';
import type { UploadedUniverseFile } from './universeFileApi';
import { speedField, universeFileChoices, worldLines } from './universeFileModel';

const uploaded: UploadedUniverseFile = {
  name: 'Moria',
  version: 'verseengine-1',
  width: 100,
  height: 50,
  distance_unit: 'km',
  route_count: 2,
  burgs: [
    { id: 1, name: 'Bree', x: 0, y: 10, capital: false },
    { id: 2, name: 'Archet', x: 50, y: 10, capital: false },
    { id: 3, name: 'Combe', x: 90, y: 10, capital: false },
  ],
  terrain: null,
  suggestions: [],
  has_universe: false,
  universe_file: {
    name: 'Moria',
    format_version: 1,
    exported_at: 1764547200,
    time_modifier: 200,
    fog_enabled: true,
    counts: { places: 3, roads: 2, stats: 2, items: 2, recipes: 1, loot_tables: 1, areas: 0, shops: 1 },
    has_map_source: false,
    secret: [[3, 2]],
    moved_to_central: 0,
    dropped: 0,
  },
};

describe('universe file import', () => {
  it('replaces with the secrets of the file', () => {
    const c = universeFileChoices(uploaded);
    expect(c.mode).toBe('replace');
    expect([...c.secret]).toEqual(['2-3']);
    expect(c.zone).toEqual([]);
  });

  it('lists the world without empty sections', () => {
    const lines = worldLines(uploaded.universe_file);
    expect(lines.map((l) => l.key)).not.toContain('activity_ui__universe_file_areas');
    expect(lines.find((l) => l.key === 'activity_ui__universe_file_items')?.count).toBe(2);
  });

  it('prefills the time speed only when it is not real time', () => {
    expect(speedField(uploaded.universe_file)).toBe('200');
    expect(speedField({ ...uploaded.universe_file, time_modifier: 100 })).toBe('');
  });
});
