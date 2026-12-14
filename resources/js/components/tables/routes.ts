/**
 * The addresses of the Tables page, written by hand while Laravel Rust has no typed routes like Wayfinder.
 */

export type QueryValue = string | number | boolean | null | undefined | QueryParams;

export type QueryParams = { [key: string]: QueryValue };

/**
 * The query string of nested parameters, with their keys in brackets as the server reads them: `filters[0][column]=id`.
 * Undefined values are left out.
 */
export function queryString(params: QueryParams): string {
    const pairs: string[] = [];

    const add = (prefix: string, value: QueryValue) => {
        if (value === undefined) {
            return;
        }

        if (value !== null && typeof value === 'object') {
            Object.entries(value).forEach(([key, item]) => add(`${prefix}[${key}]`, item));

            return;
        }

        pairs.push(`${encodeURIComponent(prefix)}=${encodeURIComponent(value === null ? '' : String(value))}`);
    };

    Object.entries(params).forEach(([key, value]) => add(key, value));

    return pairs.length ? `?${pairs.join('&')}` : '';
}

/**
 * The page of the tables of the project, with the given table opened.
 */
export const tablesUrl = (projectId: string, table: string | null = null, query: QueryParams = {}): string =>
    `/${projectId}/tables${table === null ? '' : `/${encodeURIComponent(table)}`}${queryString(query)}`;

/**
 * An endpoint of a table: its rows, its number of rows, its structure, its outline, its definition, one of its rows,
 * the form adding one, the changes of its grid, the import of a CSV file into it, the export of its rows, the profile of
 * its columns or one of the AI helpers.
 */
export const tableEndpoint = (
    projectId: string,
    table: string,
    endpoint:
        | 'rows'
        | 'count'
        | 'structure'
        | 'outline'
        | 'definition'
        | 'record'
        | 'record-form'
        | 'records'
        | 'changes'
        | 'changes/preview'
        | 'design'
        | 'design/preview'
        | 'columns/move'
        | 'columns/move/preview'
        | 'rename'
        | 'duplicate'
        | 'truncate'
        | 'import'
        | 'export'
        | 'profile'
        | 'ai/filter'
        | 'ai/insights'
        | 'ai/indexes'
        | 'ai/chat',
    query: QueryParams = {},
): string => `/${projectId}/tables/${encodeURIComponent(table)}/${endpoint}${queryString(query)}`;

/**
 * The address of a table itself, which drops it.
 */
export const tableUrl = (projectId: string, table: string): string =>
    `/${projectId}/tables/${encodeURIComponent(table)}`;

/**
 * An endpoint about the whole database: the export of its tables, or the import of a SQL script.
 */
export const databaseEndpoint = (projectId: string, endpoint: 'export' | 'import'): string =>
    `/${projectId}/${endpoint}`;

/**
 * An endpoint about the tables of the project: creating one, the statements creating it, or the assistant designing it.
 */
export const tablesEndpoint = (projectId: string, endpoint: '' | 'preview' | 'ai/design' = ''): string =>
    `/${projectId}/tables${endpoint === '' ? '' : `/${endpoint}`}`;
