import { usePage } from '@inertiajs/react';
import { useMemo } from 'react';
import type { Privilege } from '@/types/models/privilege';
import type { SharedProps } from '@/types/models/user';

const WRITING_PRIVILEGES: Privilege[] = ['insert', 'update', 'delete', 'create', 'alter', 'drop', 'index', 'import'];

/**
 * What the user may do, to hide what the server would refuse anyway: on the whole instance, and on the project of the page.
 * Nothing changes the database of a read-only project, whoever the user is.
 */
export function usePrivileges() {
    const privileges = usePage<SharedProps>().props.auth.privileges;

    return useMemo(() => {
        const root = privileges?.root ?? false;
        const global = privileges?.global ?? [];
        const project = privileges?.project ?? null;
        const readOnly = project?.readOnly ?? false;

        /** Whether the user holds the privilege on the whole instance. */
        const can = (privilege: Privilege): boolean => root || global.includes(privilege);

        /** Whether the privilege may be used in the project: one that changes the database may not while it is read-only. */
        const usable = (privilege: Privilege): boolean => !(readOnly && WRITING_PRIVILEGES.includes(privilege));

        /** Whether the user holds the privilege on the project of the page, or on the table given. */
        const canOnProject = (privilege: Privilege, table?: string): boolean =>
            usable(privilege) &&
            (root ||
                (project !== null &&
                    (project.unrestricted ||
                        project.project.includes(privilege) ||
                        (table !== undefined && (project.tables[table.toLowerCase()] ?? []).includes(privilege)))));

        /** Whether the user holds the privilege on the project or on at least one of its tables. */
        const canSomewhere = (privilege: Privilege): boolean =>
            canOnProject(privilege) ||
            (usable(privilege) &&
                Object.values(project?.tables ?? {}).some((tablePrivileges) => tablePrivileges.includes(privilege)));

        /** Whether the user may change the database of the project, which lets the agent write. */
        const writes = WRITING_PRIVILEGES.some(canSomewhere);

        /** Whether the user may grant privileges on the project of the page. */
        const canShare = root || (project?.share ?? false);

        return { root, can, canOnProject, canSomewhere, writes, canShare, readOnly };
    }, [privileges]);
}
