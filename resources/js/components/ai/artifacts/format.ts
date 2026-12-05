import { trans } from '@/lib/i18n';
import { numberFormatter } from '@/lib/intl';
import type { CellValue } from '@/types/agent';

export function formatNumber(value: number): string {
    return numberFormatter({ maximumFractionDigits: 2 }).format(value);
}

/**
 * A size in bytes with the largest unit that keeps it above 1 (o, Ko, Mo, Go in French; B, KB, MB, GB in English).
 */
export function formatBytes(bytes: number): string {
    const units = ['byte', 'kilobyte', 'megabyte', 'gigabyte'].map((unit) => trans(`common.units.${unit}`));
    const exponent = Math.min(units.length - 1, bytes > 0 ? Math.floor(Math.log(bytes) / Math.log(1024)) : 0);

    return `${formatNumber(bytes / 1024 ** exponent)} ${units[exponent]}`;
}

/**
 * A value of a cell as displayed in a table: NULL is handled by the caller, objects are shown as JSON.
 */
export function formatCell(value: CellValue | object): string {
    if (value === null) {
        return 'NULL';
    }

    if (typeof value === 'object') {
        return JSON.stringify(value);
    }

    return String(value);
}
