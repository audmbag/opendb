import { router, usePage } from '@inertiajs/react';
import { useCallback, useState } from 'react';
import { toast } from 'sonner';
import type { TableRequestError } from '@/components/tables/api';
import { requestTableData } from '@/components/tables/api';
import { usePrivileges } from '@/hooks/use-privileges';
import { trans } from '@/lib/i18n';
import type { Project } from '@/types/models/project';

/**
 * The read-only mode of the project of the page: nothing changes its database while it is on, neither the editor, nor
 * the Tables page, nor the imports, nor the agent. Only who manages the project turns it on or off; every page then
 * reads the rights shared again, and hides what would change the database.
 */
export function useProjectReadOnly() {
    const {
        props: { project },
    } = usePage<{ project?: Project }>();
    const { readOnly: shared, canOnProject } = usePrivileges();
    const canChange = canOnProject('manage_project');
    // The value asked for, shown until the rights shared are read again.
    const [asked, setAsked] = useState<boolean | null>(null);

    const change = useCallback(
        async (next: boolean) => {
            if (!project) {
                return;
            }

            setAsked(next);

            try {
                await requestTableData('put', `/projects/${project.id}/settings/read-only`, {
                    data: { readOnly: next },
                });
                toast.success(trans(next ? 'projects.read_only.enabled' : 'projects.read_only.disabled'));
                router.reload({ only: ['auth'], onFinish: () => setAsked(null) });
            } catch (exception) {
                setAsked(null);
                toast.error(trans('projects.read_only.failed'), {
                    description: (exception as TableRequestError).first(),
                });
            }
        },
        [project],
    );

    return { readOnly: asked ?? shared, canChange, changing: asked !== null, change };
}
