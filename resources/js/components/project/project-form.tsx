import { router } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { CheckCircle2Icon, ChevronLeftIcon, ChevronRightIcon, DatabaseIcon, FolderIcon } from 'lucide-react';
import { useCallback, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import Button from '@/components/form/button';
import type { WizardStep } from '@/components/form/wizard';
import Wizard from '@/components/form/wizard';
import type { DriverConfigFormProps } from '@/components/project/driver-config-form';
import DriverConfigForm from '@/components/project/driver-config-form';
import type { ProjectInfoFormRef } from '@/components/project/project-info-form';
import ProjectInfoForm from '@/components/project/project-info-form';
import { useSaveProject } from '@/hooks/use-project';
import { useProjectModal } from '@/hooks/use-project-modal';
import { useTempProjectStore } from '@/store/use-project-store';

/**
 * The steps of a new project. The step of its tables comes later: until then, the project is created from the step of
 * its database, and the home page shows it instead of opening it.
 */
const ProjectForm = () => {
    const { t } = useLaravelReactI18n();

    const { setOpen: setIsProjectModalOpen, step: currentStep, setStep: setCurrentStep } = useProjectModal();

    const [processing, setProcessing] = useState(false);

    const projectInfoFormRef = useRef<ProjectInfoFormRef>(null);
    const driverConfigRef = useRef<DriverConfigFormProps>(null);

    const { saveWithDisabledTables, processing: processingSave } = useSaveProject();
    const setDriverConfig = useTempProjectStore((d) => d.setDriverConfig);

    const handleNextStep = useCallback(async () => {
        if (projectInfoFormRef.current && currentStep === 1) {
            const response = await projectInfoFormRef.current.submit();

            if (response) {
                setCurrentStep((c) => c + 1);
            }
        }
    }, [currentStep, setCurrentStep]);

    const saveProject = useCallback(async () => {
        const response = await driverConfigRef.current?.submit();

        if (!response?.driverConfig) {
            return;
        }

        setDriverConfig(response.driverConfig);

        const project = await saveWithDisabledTables();

        if (project) {
            setIsProjectModalOpen(false);
            toast.success(t('projects.created'));
            router.reload();
        }
    }, [saveWithDisabledTables, setDriverConfig, setIsProjectModalOpen, t]);

    const steps = useMemo<WizardStep[]>(
        () => [
            {
                id: 'info',
                header: {
                    title: t('projects.steps.project'),
                    description: t('projects.steps.project_description'),
                    icon: FolderIcon,
                },
                content: (
                    <ProjectInfoForm
                        ref={projectInfoFormRef}
                        onStart={() => setProcessing(true)}
                        onFinish={() => setProcessing(false)}
                    />
                ),
            },
            {
                id: 'database',
                header: {
                    title: t('projects.steps.database'),
                    description: t('projects.steps.database_description'),
                    icon: DatabaseIcon,
                },
                content: (
                    <DriverConfigForm
                        ref={driverConfigRef}
                        onStart={() => setProcessing(true)}
                        onFinish={() => setProcessing(false)}
                    />
                ),
            },
        ],
        [t],
    );

    return (
        <div className="flex flex-col">
            <div className="p-4">
                <Wizard steps={steps} value={currentStep} onValueChange={setCurrentStep} />
            </div>

            <div className="flex items-center justify-between gap-2.5 border-t border-border bg-accent p-4">
                <Button
                    variant="outline"
                    disabled={processing || processingSave || currentStep === 1}
                    onClick={() => setCurrentStep((c) => c - 1)}
                    icon={ChevronLeftIcon}
                >
                    {t('common.previous')}
                </Button>
                {currentStep < steps.length ? (
                    <Button
                        variant="outline"
                        onClick={handleNextStep}
                        processing={processing}
                        disabled={processing}
                        icon={ChevronRightIcon}
                        className={'flex-row-reverse'}
                    >
                        {t('common.next')}
                    </Button>
                ) : (
                    <Button
                        icon={CheckCircle2Icon}
                        onClick={saveProject}
                        processing={processingSave}
                        disabled={processing}
                    >
                        {t('projects.form.create')}
                    </Button>
                )}
            </div>
        </div>
    );
};

export default ProjectForm;
