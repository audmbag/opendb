import type { CellValue } from '@/types/agent';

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
