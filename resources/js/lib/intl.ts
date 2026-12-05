import { getLocale } from '@/hooks/use-locale';

const formatters = new Map<string, unknown>();

/**
 * One formatter per language and options, created on first use: they follow the language of the interface.
 */
function cached<T>(kind: string, options: object | undefined, create: (locale: string) => T): T {
    const locale = getLocale();
    const key = `${kind}|${locale}|${JSON.stringify(options ?? {})}`;

    if (!formatters.has(key)) {
        formatters.set(key, create(locale));
    }

    return formatters.get(key) as T;
}

export const numberFormatter = (options?: Intl.NumberFormatOptions): Intl.NumberFormat =>
    cached('number', options, (locale) => new Intl.NumberFormat(locale, options));

export const dateFormatter = (options?: Intl.DateTimeFormatOptions): Intl.DateTimeFormat =>
    cached('date', options, (locale) => new Intl.DateTimeFormat(locale, options));

export const relativeTimeFormatter = (options?: Intl.RelativeTimeFormatOptions): Intl.RelativeTimeFormat =>
    cached('relative', options, (locale) => new Intl.RelativeTimeFormat(locale, options));

export const listFormatter = (options?: Intl.ListFormatOptions): Intl.ListFormat =>
    cached('list', options, (locale) => new Intl.ListFormat(locale, options));

const relativeTimeUnits: [Intl.RelativeTimeFormatUnit, number][] = [
    ['year', 31536000],
    ['month', 2592000],
    ['week', 604800],
    ['day', 86400],
    ['hour', 3600],
    ['minute', 60],
    ['second', 1],
];

/**
 * « il y a 4 jours », « dans 2 heures », null when the date cannot be read.
 */
export function formatRelativeTime(value: string): string | null {
    const time = Date.parse(value.includes('T') ? value : value.replace(' ', 'T'));

    if (Number.isNaN(time)) {
        return null;
    }

    const seconds = (time - Date.now()) / 1000;
    const [unit, size] = relativeTimeUnits.find(([, size]) => Math.abs(seconds) >= size) ?? ['second', 1];

    return relativeTimeFormatter({ numeric: 'auto' }).format(Math.round(seconds / size), unit);
}

/**
 * A whole number in the language of the interface: « 12 345 ».
 */
export function formatInteger(value: number): string {
    return numberFormatter({ maximumFractionDigits: 0 }).format(value);
}
