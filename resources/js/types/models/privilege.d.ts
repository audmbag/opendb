/**
 * A privilege of a user or a role, named like those of opendb.
 */
export type Privilege =
    | 'select'
    | 'insert'
    | 'update'
    | 'delete'
    | 'create'
    | 'alter'
    | 'drop'
    | 'index'
    | 'export'
    | 'import'
    | 'send_mail'
    | 'clone'
    | 'manage_project'
    | 'create_project'
    | 'manage_providers'
    | 'create_user';

/**
 * The privileges of the user shared with every page: those on the whole instance, and those on the project of the page.
 * Until the privileges exist, the server gives every user those of the root.
 */
export interface SharedPrivileges {
    root: boolean;
    global: Privilege[];
    project: {
        project: Privilege[];
        tables: Record<string, Privilege[]>;
        unrestricted: boolean;
        share: boolean;
    } | null;
}
