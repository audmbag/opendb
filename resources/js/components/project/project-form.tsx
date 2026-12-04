import { router } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import {
    BrainCircuitIcon,
    CheckCircle2Icon,
    ChevronLeftIcon,
    ChevronRightIcon,
    CopyIcon,
    DatabaseIcon,
    FolderIcon,
} from 'lucide-react';
import { useCallback, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import Button from '@/components/form/button';
import type { WizardStep } from '@/components/form/wizard';
import Wizard from '@/components/form/wizard';
import type { DriverConfigFormProps } from '@/components/project/driver-config-form';
import DriverConfigForm from '@/components/project/driver-config-form';
import type { ProjectInfoFormRef } from '@/components/project/project-info-form';
import ProjectInfoForm from '@/components/project/project-info-form';
import TablesSelector from '@/components/project/tables-selector';
import { useSaveProject } from '@/hooks/use-project';
import { useProjectModal } from '@/hooks/use-project-modal';
import { useTempProjectStore } from '@/store/use-project-store';

/**
 * The steps of a new project: its folder, its database, then the tables its agent may read. Until the page of a project
 * comes, the home page shows the new project instead of opening it.
 */
const ProjectForm = () => {
    const { t } = useLaravelReactI18n();

    const {
        setOpen: setIsProjectModalOpen,
        step: currentStep,
        setStep: setCurrentStep,
        setCloningOpen,
    } = useProjectModal();

    const [processing, setProcessing] = useState(false);
    const [triggeredButton, setTriggeredButton] = useState<'next' | 'cloning'>('next');

    const projectInfoFormRef = useRef<ProjectInfoFormRef>(null);
    const driverConfigRef = useRef<DriverConfigFormProps>(null);

    const { saveWithDisabledTables, tablesSelectorRef, processing: processingSave } = useSaveProject();
    const setDriverConfig = useTempProjectStore((d) => d.setDriverConfig);

    /**
     * The connection is saved as the source of the cloning, then the cloning wizard takes the place of this one.
     */
    const startCloning = useCallback(async () => {
        setTriggeredButton('cloning');

        const response = await driverConfigRef.current?.submit();

        if (response?.driverConfig) {
            setDriverConfig(response.driverConfig);
            setIsProjectModalOpen(false, 2);
            setCloningOpen(true);
        }
    }, [setCloningOpen, setDriverConfig, setIsProjectModalOpen]);

    const handleNextStep = useCallback(async () => {
        setTriggeredButton('next');

        if (projectInfoFormRef.current && currentStep === 1) {
            const response = await projectInfoFormRef.current.submit();

            if (response) {
                setCurrentStep((c) => c + 1);
            }
        }

        if (currentStep === 2 && driverConfigRef.current) {
            const response = await driverConfigRef.current.submit();

            if (response?.driverConfig) {
                setDriverConfig(response.driverConfig);
                setCurrentStep((c) => c + 1);
            }
        }
    }, [currentStep, setCurrentStep, setDriverConfig]);

    const saveProject = useCallback(async () => {
        const project = await saveWithDisabledTables();

        if (project) {
            setIsProjectModalOpen(false);
            toast.success(t('projects.created'));
            router.visit(`/${project.id}`);
        }
    }, [saveWithDisabledTables, setIsProjectModalOpen, t]);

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
            {
                id: 'tables',
                header: {
                    title: t('projects.steps.tables'),
                    description: t('projects.steps.tables_description'),
                    icon: BrainCircuitIcon,
                },
                content: <TablesSelector ref={tablesSelectorRef} />,
            },
        ],
        [tablesSelectorRef, t],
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
                    <div className="flex items-center gap-2">
                        {currentStep === 2 && (
                            <Button
                                variant="outline"
                                icon={CopyIcon}
                                processing={processing && triggeredButton === 'cloning'}
                                disabled={processing}
                                tooltip={t('projects.form.clone_tooltip')}
                                onClick={startCloning}
                            >
                                {t('projects.form.clone')}
                            </Button>
                        )}
                        <Button
                            variant="outline"
                            onClick={handleNextStep}
                            processing={processing && triggeredButton === 'next'}
                            disabled={processing}
                            icon={ChevronRightIcon}
                            className={'flex-row-reverse'}
                        >
                            {t('common.next')}
                        </Button>
                    </div>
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
