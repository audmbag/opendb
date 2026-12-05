import { router, usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { Trash2Icon, TriangleAlertIcon } from 'lucide-react';
import { useState } from 'react';
import { toast } from 'sonner';
import CardFrame from '@/components/card-frame';
import Button from '@/components/form/button';
import DeleteProjectDialog from '@/components/project/delete-project-dialog';
import { Muted } from '@/components/typograpfy/typography';
import { translateError } from '@/lib/i18n';
import type { Project } from '@/types/models/project';

/**
 * The actions that cannot be undone, like deleting the project: the list of the projects opens then.
 */
export default function DangerZoneProjectSettings() {
    const { t } = useLaravelReactI18n();
    const { project } = usePage<{ project: Project }>().props;

    const [confirming, setConfirming] = useState(false);
    const [processing, setProcessing] = useState(false);
    const [error, setError] = useState<string | undefined>(undefined);

    const deleteProject = (name: string) => {
        router.delete(`/projects/${project.id}`, {
            data: { name },
            onStart: () => setProcessing(true),
            onFinish: () => setProcessing(false),
            onError: (errors) => setError(translateError(t, 'name', errors.name)),
            onSuccess: () => toast.success(t('projects.deleted', { project: project.name }), { duration: 5000 }),
        });
    };

    return (
        <CardFrame
            title={t('projects.settings.nav.danger_zone')}
            description={t('projects.settings.danger_zone.description')}
            icon={TriangleAlertIcon}
        >
            <div className="flex flex-col justify-between gap-4 sm:flex-row sm:items-center">
                <div>
                    <p className="text-sm font-medium">{t('projects.delete.title')}</p>
                    <Muted className="text-xs">{t('projects.settings.danger_zone.delete_description')}</Muted>
                </div>
                <Button variant="destructive" icon={Trash2Icon} onClick={() => setConfirming(true)}>
                    {t('common.delete')}
                </Button>
            </div>
            <DeleteProjectDialog
                projectName={project.name}
                open={confirming}
                onOpenChange={(open) => {
                    setConfirming(open);
                    setError(undefined);
                }}
                onConfirm={deleteProject}
                processing={processing}
                error={error}
            />
        </CardFrame>
    );
}
