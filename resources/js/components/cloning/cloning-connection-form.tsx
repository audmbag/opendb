import { useLaravelReactI18n } from 'laravel-react-i18n';
import {
    BrainCircuitIcon,
    ChevronLeftIcon,
    ChevronRightIcon,
    CopyIcon,
    DatabaseIcon,
    HatGlassesIcon,
    SettingsIcon,
} from 'lucide-react';
import { useCallback, useMemo, useRef, useState } from 'react';
import CloningConfiguration from '@/components/cloning/cloning-configuration';
import type { CloningConfigurationFormRef } from '@/components/cloning/cloning-configuration';
import type { CloningPayload } from '@/components/cloning/cloning.types';
import { useCloningStore } from '@/components/cloning/cloning-store';
import TablesAnonymisation from '@/components/cloning/tables-anonymisation';
import { DatabaseStatusBar } from '@/components/database-status-bar';
import Button from '@/components/form/button';
import type { WizardStep } from '@/components/form/wizard';
import Wizard from '@/components/form/wizard';
import CloningConfirmationModal from '@/components/modals/cloning-confirmation-modal';
import CloningProgressModal from '@/components/modals/cloning-progress-modal';
import DriverConfigForm from '@/components/project/driver-config-form';
import type { DriverConfigFormProps } from '@/components/project/driver-config-form';
import TablesSelector from '@/components/project/tables-selector';
import { isDirtyObject, useSaveProject } from '@/hooks/use-project';
import { useProjectModal } from '@/hooks/use-project-modal';
import { useTempProjectStore } from '@/store/use-project-store';

/**
 * The steps of a cloning: the target database, once it answers; the anonymisation of its columns; the tables of the
 * clone and those its agent may read; the switches of the cloning. A confirmation comes before the cloning starts.
 */
const CloningConnectionForm = () => {
    const { t } = useLaravelReactI18n();

    const { setCloningOpen, setOpen, cloningFromProject, closeCloning } = useProjectModal();
    const [currentStep, setCurrentStep] = useState(1);
    const source = useTempProjectStore((state) => state.tmpProject?.driver_config);

    const driverConfigRef = useRef<DriverConfigFormProps>(null);
    const configurationRef = useRef<CloningConfigurationFormRef>(null);
    const [processing, setProcessing] = useState(false);

    const [cloningPayload, setCloningPayload] = useState<CloningPayload | null>(null);
    const [confirmationOpen, setConfirmationOpen] = useState(false);
    const [cloningStarted, setCloningStarted] = useState(false);

    const setCloningDriverConfig = useTempProjectStore((state) => state.setCloningDriverConfig);
    const cloningDriverConfig = useTempProjectStore((state) => state.cloningDriverConfig);

    const { tablesSelectorRef } = useSaveProject();

    const handleNextStep = useCallback(async () => {
        if (currentStep === 1 && driverConfigRef.current) {
            const target = driverConfigRef.current.getCloningData();

            // A target that answered and wasn't changed since is not tested again.
            if (cloningDriverConfig && !isDirtyObject(target, cloningDriverConfig)) {
                setCurrentStep((step) => step + 1);

                return;
            }

            const response = await driverConfigRef.current.testConnection();

            if (response?.success) {
                setCloningDriverConfig(target);
                setCurrentStep((step) => step + 1);
            }

            return;
        }

        setCurrentStep((step) => step + 1);
    }, [cloningDriverConfig, currentStep, setCloningDriverConfig]);

    const openConfirmation = useCallback(() => {
        if (!configurationRef.current || !cloningDriverConfig) {
            return;
        }

        const tables = useTempProjectStore.getState().tmpProject?.driver_config?.tables_info ?? [];

        setCloningPayload({
            cloningId: crypto.randomUUID(),
            cloningDriverConfig,
            // The anonymisation step is gone by now: its choices are kept in the store.
            anonymisation: useCloningStore.getState().buildDraft(),
            options: configurationRef.current.submit(),
            agentDisabled: tables.filter((table) => !table.agentAccessEnabled).map((table) => table.name),
            cloningDisabled: tables.filter((table) => !table.cloningIncludingEnabled).map((table) => table.name),
        });
        setConfirmationOpen(true);
    }, [cloningDriverConfig]);

    const confirmCloning = useCallback(() => {
        setConfirmationOpen(false);
        setCloningStarted(true);
    }, []);

    const steps = useMemo<WizardStep[]>(
        () => [
            {
                id: 'database',
                header: {
                    title: t('cloning.ui.steps.target'),
                    description: t('cloning.ui.steps.target_description'),
                    icon: DatabaseIcon,
                },
                content: (
                    <DriverConfigForm
                        ref={driverConfigRef}
                        cloning
                        onStart={() => setProcessing(true)}
                        onFinish={() => setProcessing(false)}
                    />
                ),
            },
            {
                id: 'anonymisation',
                header: {
                    title: t('cloning.ui.steps.anonymisation'),
                    description: t('cloning.ui.steps.anonymisation_description'),
                    icon: HatGlassesIcon,
                },
                content: <TablesAnonymisation />,
            },
            {
                id: 'tables',
                header: {
                    title: t('projects.steps.tables'),
                    description: t('projects.steps.tables_description'),
                    icon: BrainCircuitIcon,
                },
                content: <TablesSelector ref={tablesSelectorRef} cloning />,
            },
            {
                id: 'options',
                header: {
                    title: t('cloning.ui.steps.options'),
                    description: t('cloning.ui.configuration_options'),
                    icon: SettingsIcon,
                },
                content: <CloningConfiguration ref={configurationRef} />,
            },
        ],
        [tablesSelectorRef, t],
    );

    return (
        <div className="flex flex-col">
            {source && (
                <DatabaseStatusBar
                    driver_config={source}
                    showLabels={false}
                    className="rounded-none border-b border-border bg-accent shadow-none ring-transparent"
                />
            )}

            <div className="p-4">
                <Wizard steps={steps} value={currentStep} onValueChange={setCurrentStep} />
            </div>

            <div className="flex items-center justify-between gap-2.5 border-t border-border bg-accent p-4">
                {currentStep === 1 ? (
                    <Button
                        variant="outline"
                        disabled={processing}
                        onClick={() => {
                            // Back to the creation keeps the target typed; an open project has nothing to go back to.
                            if (cloningFromProject) {
                                closeCloning();

                                return;
                            }

                            setCloningOpen(false);
                            setOpen(true, 2);
                        }}
                        tooltip={t('cloning.ui.cancel_tooltip')}
                    >
                        {t('cloning.ui.cancel')}
                    </Button>
                ) : (
                    <Button
                        variant="outline"
                        disabled={processing}
                        onClick={() => setCurrentStep((step) => step - 1)}
                        icon={ChevronLeftIcon}
                    >
                        {t('common.previous')}
                    </Button>
                )}
                {currentStep < steps.length ? (
                    <Button
                        variant="outline"
                        onClick={handleNextStep}
                        processing={processing}
                        disabled={processing}
                        icon={ChevronRightIcon}
                        className="flex-row-reverse"
                    >
                        {t('common.next')}
                    </Button>
                ) : (
                    <Button icon={CopyIcon} className="flex-row-reverse" onClick={openConfirmation}>
                        {t('cloning.ui.clone_and_create')}
                    </Button>
                )}
            </div>

            {source && cloningPayload && (
                <CloningConfirmationModal
                    open={confirmationOpen}
                    onOpenChange={setConfirmationOpen}
                    source={source}
                    payload={cloningPayload}
                    onConfirm={confirmCloning}
                />
            )}

            {cloningStarted && source && cloningPayload && (
                <CloningProgressModal
                    source={source}
                    payload={cloningPayload}
                    onCancel={() => setCloningStarted(false)}
                />
            )}
        </div>
    );
};

export default CloningConnectionForm;
