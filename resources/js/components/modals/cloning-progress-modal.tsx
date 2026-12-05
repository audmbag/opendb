import { router, useHttp } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { ArrowRightIcon, BanIcon, CopyIcon, ScrollTextIcon, SettingsIcon } from 'lucide-react';
import { motion } from 'motion/react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import Alert from '@/components/alert';
import CloningProgressDetails, { formatElapsed } from '@/components/cloning/cloning-progress-details';
import type { CloningPayload, CloningReport, CloningResponse } from '@/components/cloning/cloning.types';
import DataTransferAnimation from '@/components/cloning/data-transfer-animation';
import type { TransferStatus } from '@/components/cloning/data-transfer-animation';
import { useCloningProgress } from '@/components/cloning/use-cloning-progress';
import Button from '@/components/form/button';
import CloningReportModal from '@/components/modals/cloning-report-modal';
import Modal from '@/components/modals/modal';
import { Muted, Small } from '@/components/typograpfy/typography';
import { useProjectModal } from '@/hooks/use-project-modal';
import { trans, translateMessage } from '@/lib/i18n';
import { useTempProjectStore } from '@/store/use-project-store';
import type { DriverConfig } from '@/types/databases';

type Props = {
    source: DriverConfig;
    payload: CloningPayload;
    onCancel: () => void;
};

const STATUS_TEXTS: Record<TransferStatus, { title: string; description: string; message: string }> = {
    transferring: {
        title: 'cloning.ui.status.transferring.title',
        description: 'cloning.ui.status.transferring.description',
        message: 'cloning.ui.status.transferring.message',
    },
    success: {
        title: 'cloning.ui.status.success.title',
        description: 'cloning.ui.status.success.description',
        message: 'cloning.ui.status.success.message',
    },
    warning: {
        title: 'cloning.ui.status.warning.title',
        description: 'cloning.ui.status.warning.description',
        message: 'cloning.ui.status.warning.message',
    },
    error: {
        title: 'cloning.ui.status.error.title',
        description: 'cloning.ui.status.error.description',
        message: 'cloning.ui.status.error.message',
    },
    cancelled: {
        title: 'cloning.ui.status.cancelled.title',
        description: 'cloning.ui.status.cancelled.description',
        message: 'cloning.ui.status.cancelled.message',
    },
};

/**
 * The cloning under way, started as the window opens: its progress, then its outcome and its report. A cloning that
 * can't start shows why, to change the configuration.
 */
export default function CloningProgressModal({ source, payload, onCancel }: Props) {
    const { t } = useLaravelReactI18n();
    const projectId = useTempProjectStore((state) => state.tmpProject?.id);
    const clearTempProject = useTempProjectStore((state) => state.clear);
    const { setCloningOpen, cloningFromProject, closeCloning } = useProjectModal();
    const [clonedProjectId, setClonedProjectId] = useState<string | null>(null);

    const { post } = useHttp<CloningPayload, CloningResponse>(payload);

    const [failure, setFailure] = useState<string | null>(null);
    const [status, setStatus] = useState<TransferStatus>('transferring');
    const [report, setReport] = useState<CloningReport | null>(null);
    const [reportOpen, setReportOpen] = useState(false);

    const startedRef = useRef(false);
    const running = status === 'transferring' && failure === null;
    const { progress, elapsedSeconds, cancel, isCancelling } = useCloningProgress(
        projectId,
        payload.cloningId,
        running,
    );

    useEffect(() => {
        if (startedRef.current || !projectId) {
            return;
        }

        startedRef.current = true;

        post(`/projects/${projectId}/save-with-cloning`, {
            onSuccess: (response) => {
                setReport(response.report ?? null);
                setStatus(response.status);
                setClonedProjectId(response.status === 'cancelled' ? null : response.projectId);
            },
            onError: (errors) => {
                const error = Object.values(errors).map(String)[0];
                // A refused anonymisation names its column: a key of lang/ with its parameters.
                const reason = error?.startsWith('{') ? translateMessage(trans, error) : error && trans(error);

                setFailure(
                    reason ? trans('cloning.errors.failed', { error: reason }) : trans('common.unexpected_error'),
                );
                setStatus('error');
            },
            onHttpException: () => {
                setFailure(trans('common.unexpected_error'));
                setStatus('error');
            },
            onNetworkError: () => {
                setFailure(trans('common.unexpected_error'));
                setStatus('error');
            },
        }).catch(() => null);
    }, [post, projectId]);

    // The draft now works on its clone, or the clone of an open project is a new project: the wizard is done, and
    // that project opens.
    const openProject = useCallback(() => {
        const openedId = clonedProjectId ?? projectId;

        if (cloningFromProject) {
            closeCloning();
        } else {
            setCloningOpen(false);
            clearTempProject();
        }

        toast.success(t('projects.created'));
        router.visit(`/${openedId}`);
    }, [clearTempProject, cloningFromProject, closeCloning, clonedProjectId, projectId, setCloningOpen, t]);

    return (
        <>
            <Modal
                open
                showHeader
                showCloseButton={status !== 'transferring'}
                onOpenChange={(open) => !open && status !== 'transferring' && onCancel()}
                className="h-auto sm:max-w-md"
                title={failure ? t('cloning.ui.interrupted') : t(STATUS_TEXTS[status].title)}
                description={failure ? t('cloning.ui.not_started') : t(STATUS_TEXTS[status].description)}
                icon={CopyIcon}
            >
                {failure ? (
                    <div className="flex flex-col gap-4 p-4">
                        <Alert variant="destructive" title={t('cloning.ui.rejected')} message={failure} />
                        <Button variant="outline" icon={SettingsIcon} onClick={onCancel}>
                            {t('cloning.ui.edit_configuration')}
                        </Button>
                    </div>
                ) : (
                    <div className="flex flex-col items-center gap-4 p-6 text-center">
                        <DataTransferAnimation
                            source={{ driverId: source.driver_id, database: source.database }}
                            destination={{
                                driverId: payload.cloningDriverConfig.driver_id,
                                database: payload.cloningDriverConfig.database,
                            }}
                            status={status}
                        />
                        <Small>
                            {status === 'transferring'
                                ? t('cloning.ui.cloning_to', { database: payload.cloningDriverConfig.database })
                                : t('cloning.ui.destination', { database: payload.cloningDriverConfig.database })}
                        </Small>
                        {running ? (
                            <CloningProgressDetails progress={progress} elapsedSeconds={elapsedSeconds} />
                        ) : (
                            elapsedSeconds > 0 && (
                                <Muted className="tabular-nums">
                                    {t('cloning.ui.progress.duration', { time: formatElapsed(elapsedSeconds) })}
                                </Muted>
                            )
                        )}
                        <Muted>{t(STATUS_TEXTS[status].message)}</Muted>
                    </div>
                )}

                {running && (
                    <div className="flex justify-end border-t border-border bg-accent p-4">
                        <Button
                            variant="outline"
                            icon={BanIcon}
                            processing={isCancelling}
                            onClick={cancel}
                            confirmation={{
                                title: t('cloning.ui.cancel_title'),
                                description: t('cloning.ui.cancel_description'),
                                icon: BanIcon,
                                confirmText: t('cloning.ui.cancel'),
                                cancelText: t('cloning.ui.keep_cloning'),
                            }}
                        >
                            {isCancelling ? t('cloning.ui.cancelling') : t('cloning.ui.cancel')}
                        </Button>
                    </div>
                )}

                {!failure && status !== 'transferring' && (
                    <motion.div
                        className="flex items-center justify-between gap-2.5 border-t border-border bg-accent p-4"
                        initial={{ opacity: 0, y: 8 }}
                        animate={{ opacity: 1, y: 0 }}
                        transition={{ duration: 0.3, ease: 'easeOut', delay: 0.4 }}
                    >
                        {report ? (
                            <Button variant="outline" icon={ScrollTextIcon} onClick={() => setReportOpen(true)}>
                                {t('cloning.ui.see_report')}
                            </Button>
                        ) : (
                            <span />
                        )}
                        {status === 'cancelled' ? (
                            <Button variant="outline" icon={SettingsIcon} onClick={onCancel}>
                                {t('cloning.ui.edit_configuration')}
                            </Button>
                        ) : (
                            <Button icon={ArrowRightIcon} className="flex-row-reverse" onClick={openProject}>
                                {t('projects.open')}
                            </Button>
                        )}
                    </motion.div>
                )}
            </Modal>

            {reportOpen && report && <CloningReportModal report={report} onClose={() => setReportOpen(false)} />}
        </>
    );
}
