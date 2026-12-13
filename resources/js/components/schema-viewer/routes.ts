import { queryString } from '@/components/tables/routes';

/**
 * The addresses of the ERD tab and of the structure drawn in the chat and in Tables, written by hand while Laravel
 * Rust has no typed routes like Wayfinder.
 */

export const erdUrl = (projectId: string): string => `/${projectId}/erd`;

/**
 * An endpoint of the ERD tab: the places of the moved tables, or the export of the structure as text.
 */
export const erdEndpoint = (projectId: string, endpoint: 'layout' | 'export'): string =>
    `/${projectId}/erd/${endpoint}`;

/**
 * The structure of every table, or of one table with, when asked, the tables linked to it. The tables hidden from the
 * agent are left out, unless they are asked for.
 */
export const schemaUrl = (
    projectId: string,
    table: string | null = null,
    query: { withRelatedTables?: boolean; withAgentHiddenTables?: boolean } = {},
): string =>
    `/${projectId}/schema/${table === null ? 'database' : `table/${encodeURIComponent(table)}`}${queryString(query)}`;
