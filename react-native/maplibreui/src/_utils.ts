import { Settings, I18nManager, Platform } from 'react-native';

type UnitStyle = 'short' | 'long';

type DurationUnit = 'days' | 'hours' | 'minutes' | 'seconds';

type CalculatedResult = {
  days: number;
  hours: number;
  minutes: number;
  seconds: number;
};

export type Formatter = {
  format(input: number): string;
};

export function LocalizedDurationFormatter(): Formatter {
  const units: DurationUnit[] = ['days', 'hours', 'minutes', 'seconds'];
  const unitStyle: UnitStyle = 'short';

  function calculate(durationSeconds: number): CalculatedResult {
    // Each unit takes only the whole part and leaves the rest to the next one.
    // Rounding here would count the same time twice: 45 minutes would read "1h 45m".
    let remainingDuration = durationSeconds;
    const result: CalculatedResult = {
      days: 0,
      hours: 0,
      minutes: 0,
      seconds: 0,
    };

    // Extract the days from the duration
    if (units.find((u) => u === 'days')) {
      const days = Math.floor(remainingDuration / (24 * 60 * 60));
      remainingDuration %= 24 * 60 * 60;
      result.days = days;
    }

    // Extract the hours from the duration
    if (units.find((u) => u === 'hours')) {
      const hours = Math.floor(remainingDuration / (60 * 60));
      remainingDuration %= 60 * 60;
      result.hours = hours;
    }

    // Extract the minutes from the duration
    if (units.find((u) => u === 'minutes')) {
      const minutes = Math.floor(remainingDuration / 60);
      remainingDuration %= 60;
      result.minutes = minutes;
    }

    // Extract the seconds from the duration
    if (units.find((u) => u === 'seconds')) {
      const seconds = Math.floor(remainingDuration);
      result.seconds = seconds;
    }

    return result;
  }

  function getUnitString(unit: DurationUnit, value: number): string {
    const plural = value != 1 ? 's' : '';

    switch (unitStyle) {
      case 'short':
        switch (unit) {
          case 'seconds':
            return 's';
          case 'minutes':
            return 'm';
          case 'hours':
            return 'h';
          case 'days':
            return 'd';
        }
        break;
      case 'long':
        switch (unit) {
          case 'seconds':
            return `${value} ${unit}${plural}`;
          case 'minutes':
            return `${value} ${unit}${plural}`;
          case 'hours':
            return `${value} ${unit}${plural}`;
          case 'days':
            return `${value} ${unit}${plural}`;
        }
        break;
      default:
        return '';
    }
  }

  function format(input: number): string {
    const durationRecord = calculate(input);
    const nonZeroUnits = Object.entries(durationRecord).filter(
      (it) => it[1] > 0
    );

    // Under one second, show "0s" rather than an empty string.
    if (nonZeroUnits.length === 0) {
      return `0${getUnitString('seconds', 0)}`;
    }

    return nonZeroUnits
      .flatMap((it) => `${it[1]}${getUnitString(it[0] as DurationUnit, it[1])}`)
      .join(' ');
  }

  return {
    format,
  };
}

export function getLocale() {
  let currentLocale = 'en';

  if (Platform.OS === 'ios') {
    const settings = Settings.get('AppleLocale');
    const locale = settings || settings?.[0];
    if (locale) currentLocale = locale;
  } else {
    const locale = I18nManager.getConstants().localeIdentifier;
    if (locale) currentLocale = locale;
  }

  return currentLocale;
}

export function LocalizedDistanceFormatter(): Formatter {
  const locale = getLocale().replace('_', '-');
  function format(input: number): string {
    // We want to the distance in kilometers only if it's greater than 1000 meters
    const distanceInKilometers = input / 1000;
    if (distanceInKilometers > 1) {
      return new Intl.NumberFormat(locale, {
        style: 'unit',
        unit: 'kilometer',
        unitDisplay: 'short',
        maximumFractionDigits: 0,
      }).format(distanceInKilometers);
    } else {
      return new Intl.NumberFormat(locale, {
        style: 'unit',
        unit: 'meter',
        unitDisplay: 'short',
        maximumFractionDigits: 0,
      }).format(input);
    }
  }

  format.unit = 'm';

  return {
    format,
  };
}
