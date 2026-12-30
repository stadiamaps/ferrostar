import { describe, expect, it, vi } from 'vitest';

vi.mock('react-native', () => ({
  I18nManager: { getConstants: () => ({ localeIdentifier: 'en_US' }) },
  Platform: { OS: 'android' },
  Settings: { get: () => undefined },
}));

import { LocalizedDurationFormatter } from '../_utils';

const MINUTE = 60;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

describe('LocalizedDurationFormatter', () => {
  const formatter = LocalizedDurationFormatter();

  it.each([
    [1, '1s'],
    [29, '29s'],
    [30, '30s'],
    [59, '59s'],
    [MINUTE, '1m'],
    [MINUTE + 45, '1m 45s'],
    [29 * MINUTE, '29m'],
    [30 * MINUTE, '30m'],
    [45 * MINUTE, '45m'],
    [HOUR - 1, '59m 59s'],
    [HOUR, '1h'],
    [HOUR + 45 * MINUTE, '1h 45m'],
    [12 * HOUR, '12h'],
    [DAY - 1, '23h 59m 59s'],
    [DAY, '1d'],
    [DAY + 13 * HOUR + 31 * MINUTE + 31, '1d 13h 31m 31s'],
  ])('formats %d seconds as %s', (seconds, expected) => {
    expect(formatter.format(seconds)).toBe(expected);
  });

  it('drops fractions of a second instead of rounding up to 60s', () => {
    expect(formatter.format(59.6)).toBe('59s');
    expect(formatter.format(HOUR - 0.4)).toBe('59m 59s');
  });

  it.each([0, 0.4, 0.9])('formats %d seconds as 0s', (seconds) => {
    expect(formatter.format(seconds)).toBe('0s');
  });

  it('adds up to the whole seconds of the input', () => {
    const secondsPerUnit = { d: DAY, h: HOUR, m: MINUTE, s: 1 };

    for (let seconds = 0; seconds <= 2 * DAY; seconds += 7) {
      let total = 0;
      for (const part of formatter.format(seconds).split(' ')) {
        const unit = part.slice(-1) as keyof typeof secondsPerUnit;
        total += Number(part.slice(0, -1)) * secondsPerUnit[unit];
      }
      expect(total).toBe(seconds);
    }
  });
});
