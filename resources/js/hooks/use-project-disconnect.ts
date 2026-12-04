import { router } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { useCallback, useState } from 'react';
import { toast } from 'sonner';
import { projectEntryUrl, rememberLastProjectPage } from '@/lib/last-project-page';
import type { Project } from '@/types/models/project';

/**
 * Leave the project for the list of the projects. Nothing can be lost yet: the warning about the work in progress
 * (changes of tables, SQL files, queries, answers of the agent) comes back with the pages that make it.
 */
export function useProjectDisconnect(project: Project) {
    const { t } = useLaravelReactI18n();
    const [processing, setProcessing] = useState(false);

    const disconnect = useCallback(() => {
        setProcessing(true);
        rememberLastProjectPage(project.id);
        router.cancelAll();

        router.post(
            `/${project.id}/disconnect`,
            {},
            {
                onSuccess: () => {
                    // The page of the projects has its own toaster, mounted with it.
                    window.setTimeout(() =>
                        toast.success(t('projects.disconnection.done', { project: project.name }), {
                            action: {
                                label: t('projects.disconnection.reopen'),
                                onClick: () => router.visit(projectEntryUrl(project.id)),
                            },
                        }),
                    );
                },
                onHttpException: () => {
                    toast.error(t('projects.disconnection.failed'));
                },
                onNetworkError: () => {
                    toast.error(t('projects.disconnection.failed'));
                },
                onFinish: () => setProcessing(false),
            },
        );
    }, [project.id, project.name, t]);

    return { disconnect, processing };
}
