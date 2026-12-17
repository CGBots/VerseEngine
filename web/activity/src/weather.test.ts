import { describe, expect, it } from 'vitest';
import { universeDay, weatherAt, type WeatherInfo } from './weather';

describe('weather', () => {
  const clock = { origin: 1000, phase_duration_secs: 100 };
  it('counts universe days from time zero', () => {
    expect(universeDay(999, clock)).toBe(0);
    expect(universeDay(1399, clock)).toBe(0);
    expect(universeDay(1400, clock)).toBe(1);
  });
  it('picks today and tomorrow from the forecast', () => {
    const info: WeatherInfo = { climate: 'tempere', days: [{ day: 4, weather: 'pluie', season: 'ete' }, { day: 5, weather: 'beau', season: 'ete' }] };
    expect(weatherAt(info, 4).today?.weather).toBe('pluie');
    expect(weatherAt(info, 4).tomorrow?.weather).toBe('beau');
    expect(weatherAt(info, 6).today).toBeUndefined();
    expect(weatherAt(null, 4).today).toBeUndefined();
  });
});
