import { router, usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { CopyIcon, DatabaseIcon, SaveIcon } from 'lucide-react';
import { useCallback, useRef, useState } from 'react';
import { toast } from 'sonner';
import Alert from '@/components/alert';
import CardFrame from '@/components/card-frame';
import Button from '@/components/form/button';
import type { DriverConfigFormProps } from '@/components/project/driver-config-form';
import DriverConfigForm from '@/components/project/driver-config-form';
import { Muted } from '@/components/typograpfy/typography';
import { usePrivileges } from '@/hooks/use-privileges';
import { useProjectModal } from '@/hooks/use-project-modal';
import { useProjectSettingsDialog } from '@/hooks/use-project-settings-modal';
import type { Project } from '@/types/models/project';

/**
 * The connection to the database of the project, saved only once the database answers: its secrets left empty stay
 * the saved ones. The database may also be cloned into a new project, by who holds CLONE on it.
 */
export default function DatabaseProjectSettings() {
    const { t } = useLaravelReactI18n();
    const { project } = usePage<{ project: Project }>().props;
    const { cloneProject } = useProjectModal();
    const canClone = usePrivileges().canOnProject('clone');
    const { close } = useProjectSettingsDialog();

    const formRef = useRef<DriverConfigFormProps>(null);
    const [processing, setProcessing] = useState(false);

    const save = useCallback(async () => {
        const response = await formRef.current?.submit();

        if (response?.message) {
            toast.success(t(response.message));
            router.reload({ only: ['project'] });
        }
    }, [t]);

    const clone = useCallback(() => {
        close();
        cloneProject(project);
    }, [cloneProject, close, project]);

    return (
        <div className="flex flex-col gap-4">
            <Alert
                variant="warning"
                title={t('projects.settings.database.change_title')}
                message={t('projects.settings.database.change_message')}
            />
            <CardFrame
                title={t('projects.settings.database.connection')}
                description={t('projects.settings.database.connection_description')}
                icon={DatabaseIcon}
                processing={processing}
            >
                <div className="flex flex-col gap-4">
                    <DriverConfigForm
                        ref={formRef}
                        savedProject={project}
                        onStart={() => setProcessing(true)}
                        onFinish={() => setProcessing(false)}
                    />
                    <div className="flex justify-end">
                        <Button icon={SaveIcon} processing={processing} onClick={save}>
                            {t('projects.settings.database.save')}
                        </Button>
                    </div>
                </div>
            </CardFrame>
            {canClone && (
                <CardFrame>
                    <div className="flex flex-col justify-between gap-4 sm:flex-row sm:items-center">
                        <div>
                            <p className="text-sm font-medium">{t('projects.settings.cloning.title')}</p>
                            <Muted className="text-xs">{t('projects.settings.cloning.description')}</Muted>
                        </div>
                        <Button variant="secondary" icon={CopyIcon} disabled={!project.driver_config} onClick={clone}>
                            {t('projects.settings.cloning.action')}
                        </Button>
                    </div>
                </CardFrame>
            )}
        </div>
    );
}
