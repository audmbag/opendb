import { queryString } from '@/components/tables/routes';
import type { QueryParams } from '@/components/tables/routes';
import { encodePath } from './file-tree';

/**
 * The addresses of the SQL editor and of the console, written by hand while Laravel Rust has no typed routes like
 * Wayfinder.
 */

export const sqlEditorUrl = (projectId: string): string => `/${projectId}/sql-editor`;

/**
 * An endpoint of the editor: a run, its next rows, its interruption, its download, its plan, its review by the agent,
 * the read-only mode, the history, the snippets, or the lists of files and folders.
 */
export const sqlEditorEndpoint = (
    projectId: string,
    endpoint:
        | 'run'
        | 'rows'
        | 'cancel'
        | 'export'
        | 'explain'
        | 'review'
        | 'history'
        | 'snippets'
        | 'files'
        | 'folders',
    query: QueryParams = {},
): string => `/${projectId}/sql-editor/${endpoint}${queryString(query)}`;

/**
 * A .sql file of the editor, named by its path, whose slashes stay in the URL. A PATCH renames or moves it.
 */
export const sqlFileUrl = (projectId: string, path: string): string =>
    `/${projectId}/sql-editor/files/${encodePath(path)}`;

/**
 * A folder of the editor, named by its path. A PATCH renames or moves it.
 */
export const sqlFolderUrl = (projectId: string, path: string): string =>
    `/${projectId}/sql-editor/folders/${encodePath(path)}`;

/**
 * The console of the Tables page, and the statements the agent writes for it.
 */
export const consoleUrl = (projectId: string): string => `/${projectId}/database/query`;

/**
 * Whether every statement of a script may run, asked before a statement that may lose data is confirmed.
 */
export const checkQueryUrl = (projectId: string): string => `/${projectId}/database/query/check`;

export const writeQueryUrl = (projectId: string): string => `/${projectId}/database/query/write`;
