import { useLaravelReactI18n } from 'laravel-react-i18n';
import type { LucideIcon } from 'lucide-react';
import { BanIcon, CircleCheckIcon, CircleXIcon, ScrollTextIcon, TriangleAlertIcon } from 'lucide-react';
import type { ClonedTable, CloningReport } from '@/components/cloning/cloning.types';
import { formatElapsed } from '@/components/cloning/cloning-progress-details';
import Modal from '@/components/modals/modal';
import { Badge } from '@/components/reui/badge';
import { Muted } from '@/components/typograpfy/typography';
import { translateMessage } from '@/lib/i18n';
import { numberFormatter } from '@/lib/intl';
import { cn } from '@/lib/utils';

type Props = {
    report: CloningReport;
    onClose: () => void;
};

type Tone = 'default' | 'success' | 'warning' | 'error';

const TONE_CLASSES: Record<Tone, string> = {
    default: 'text-muted-foreground',
    success: 'text-emerald-600 dark:text-emerald-400',
    warning: 'text-amber-600 dark:text-amber-400',
    error: 'text-destructive',
};

const TABLE_LINES: Record<ClonedTable['status'], { icon: LucideIcon; tone: Tone; message: string }> = {
    transferred: { icon: CircleCheckIcon, tone: 'success', message: 'cloning.ui.logs.table_transferred' },
    failed: { icon: CircleXIcon, tone: 'error', message: 'cloning.ui.logs.table_failed' },
    skipped_by_flag: { icon: BanIcon, tone: 'default', message: 'cloning.ui.report.skipped_by_flag' },
    skipped_by_cascade: { icon: BanIcon, tone: 'default', message: 'cloning.ui.report.skipped_by_cascade' },
    skipped_by_schema_failure: {
        icon: CircleXIcon,
        tone: 'error',
        message: 'cloning.ui.report.skipped_by_schema_failure',
    },
    skipped_by_failure: { icon: BanIcon, tone: 'warning', message: 'cloning.ui.report.skipped_by_failure' },
};

const Stat = ({ label, value, className }: { label: string; value: string; className?: string }) => (
    <div className="flex flex-col gap-0.5 rounded-md border border-border bg-muted/50 px-3 py-2">
        <span className="text-xs text-muted-foreground">{label}</span>
        <span className={cn('text-sm font-medium', className)}>{value}</span>
    </div>
);

const Line = ({
    icon: Icon,
    tone,
    message,
    detail,
}: {
    icon: LucideIcon;
    tone: Tone;
    message: string;
    detail?: string | null;
}) => (
    <li className="flex items-start gap-2 border-b border-border px-3 py-2 last:border-b-0">
        <Icon className={cn('mt-px size-3.5 shrink-0', TONE_CLASSES[tone])} />
        <div className="flex min-w-0 flex-col gap-0.5">
            <span className="break-words">{message}</span>
            {detail && <span className={cn('break-all', TONE_CLASSES[tone])}>{detail}</span>}
        </div>
    </li>
);

/**
 * What the cloning did: its figures, each table with its outcome, and its warnings: what the target refused or
 * couldn't be written for it.
 */
export default function CloningReportModal({ report, onClose }: Props) {
    const { t } = useLaravelReactI18n();
    const format = (value: number) => numberFormatter().format(value);
    const count = (...statuses: ClonedTable['status'][]) =>
        report.tables.filter((table) => statuses.includes(table.status)).length;
    const failed = count('failed', 'skipped_by_schema_failure');

    return (
        <Modal
            open
            showHeader
            onOpenChange={(open) => !open && onClose()}
            className="h-auto sm:max-w-2xl"
            title={t('cloning.ui.report_title')}
            description={`${report.source} → ${report.target}`}
            icon={ScrollTextIcon}
        >
            <div className="flex flex-col gap-4 p-4">
                <div className="flex flex-wrap items-center gap-2">
                    <Badge variant={report.status === 'success' ? 'success-light' : 'warning-light'}>
                        {report.status === 'success' ? t('cloning.ui.success') : t('cloning.ui.warnings')}
                    </Badge>
                </div>
                <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                    <Stat
                        label={t('cloning.ui.stats.duration')}
                        value={formatElapsed(Math.round(report.durationSeconds))}
                    />
                    <Stat label={t('cloning.ui.stats.rows')} value={format(report.totalRows)} />
                    <Stat label={t('cloning.ui.stats.tables_transferred')} value={format(count('transferred'))} />
                    <Stat
                        label={t('cloning.ui.stats.tables_failed')}
                        value={format(failed)}
                        className={cn({ [TONE_CLASSES.error]: failed > 0 })}
                    />
                    <Stat
                        label={t('cloning.ui.stats.tables_skipped')}
                        value={format(count('skipped_by_flag', 'skipped_by_cascade', 'skipped_by_failure'))}
                    />
                    <Stat
                        label={t('cloning.ui.stats.warnings')}
                        value={format(report.warnings.length)}
                        className={cn({ [TONE_CLASSES.warning]: report.warnings.length > 0 })}
                    />
                </div>
                <ul className="max-h-80 overflow-auto rounded-md border border-border bg-muted/30 font-mono text-xs">
                    {report.tables.map((table) => {
                        const line = TABLE_LINES[table.status];

                        return (
                            <Line
                                key={table.name}
                                icon={line.icon}
                                tone={line.tone}
                                message={t(line.message, { table: table.name, rows: format(table.rows) })}
                                detail={table.error && translateMessage(t, table.error)}
                            />
                        );
                    })}
                    {report.warnings.map((warning, index) => {
                        // A warning the server explains is translated; a statement the target refused is shown as is.
                        const explained = translateMessage(t, warning);
                        const isExplained = explained !== warning;

                        return (
                            <Line
                                key={`warning-${index}`}
                                icon={TriangleAlertIcon}
                                tone="warning"
                                message={isExplained ? explained : t('cloning.ui.report.warning')}
                                detail={isExplained ? undefined : warning}
                            />
                        );
                    })}
                </ul>
                {report.tables.length === 0 && <Muted className="text-center">{t('cloning.ui.logs_empty')}</Muted>}
            </div>
        </Modal>
    );
}
