import { describe, expect, it } from 'vitest';
import { myDataMessage } from './MyData';

describe('myDataMessage', () => {
  it('maps server answers to the settings messages', () => {
    expect(myDataMessage('my_data__sent')).toBe('activity_ui__my_data_sent');
    expect(myDataMessage('my_data__dm_failed')).toBe('activity_ui__my_data_dm_failed');
    expect(myDataMessage('my_data__too_big')).toBe('activity_ui__my_data_too_big');
    expect(myDataMessage('activity__busy')).toBe('activity__busy');
  });
});
