import type { GridRow } from '@/components/tables/data-grid/data-grid';
import type { Row } from '@/components/tables/types';
import type { RecordKey } from '@/types/agent';

export const keyOf = (row: Row, primaryKey: string[]): RecordKey =>
    Object.fromEntries(primaryKey.map((column) => [column, row[column] ?? null]));

/**
 * The rows of the grid, numbered from the first row of the page, each known by its primary key when the table has one,
 * so that the grid keeps its place across pages and refreshes.
 */
export function buildGridRows(rows: Row[], offset: number, primaryKey: string[]): GridRow[] {
    return rows.map((values, index) => ({
        id: primaryKey.length ? JSON.stringify(keyOf(values, primaryKey)) : `row-${offset + index}`,
        values,
        number: offset + index + 1,
    }));
}
