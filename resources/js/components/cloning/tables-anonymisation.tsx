import { useHttp } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { DatabaseBackupIcon, RefreshCwIcon, ScanSearchIcon, Table2Icon } from 'lucide-react';
import { useMemo } from 'react';
import Alert from '@/components/alert';
import CardFrame from '@/components/card-frame';
import { useCloningStore } from '@/components/cloning/cloning-store';
import type { CloningClientPayload } from '@/components/cloning/cloning.types';
import TablesAnonymisationColumns from '@/components/cloning/tables-anonymisation-columns';
import { EmptyState } from '@/components/empty-state';
import Button from '@/components/form/button';
import { SmallSideBar, SmallSideBarContent, SmallSideBarProvider } from '@/components/sm-side-bar/small-side-bar';
import type { SmallSidebarNavItem } from '@/components/sm-side-bar/types';
import { Muted } from '@/components/typograpfy/typography';
import { Separator } from '@/components/ui/separator';
import { useTempProjectStore } from '@/store/use-project-store';

const TablesAnonymisationContent = ({ cloningPayload }: { cloningPayload: CloningClientPayload }) => {
    const { t, tChoice } = useLaravelReactI18n();
    const clear = useCloningStore((state) => state.clear);
    const resetAll = useCloningStore((state) => state.resetAll);

    const tables: SmallSidebarNavItem[] = useMemo(
        () =>
            cloningPayload.tables.map((table) => ({
                name: table.name,
                value: table.name,
                icon: Table2Icon,
                badge: table.columns.length.toString(),
                component: <TablesAnonymisationColumns table={table} />,
            })),
        [cloningPayload.tables],
    );

    const columnCount = useMemo(
        () => cloningPayload.tables.reduce((count, table) => count + table.columns.length, 0),
        [cloningPayload.tables],
    );

    return (
        <div className="flex flex-col gap-4">
            <div className="flex items-center justify-between gap-4">
                <div className="flex gap-2">
                    <Button
                        icon={DatabaseBackupIcon}
                        tooltip={t('cloning.ui.keep_all_tooltip')}
                        variant="secondary"
                        onClick={clear}
                    >
                        {t('cloning.ui.keep_all')}
                    </Button>
                    <Button
                        icon={RefreshCwIcon}
                        tooltip={t('cloning.ui.reset_all_tooltip')}
                        variant="secondary"
                        onClick={resetAll}
                    />
                </div>
                <div className="flex items-center gap-2">
                    <Muted>{tChoice('tables.counts.tables', tables.length)}</Muted>
                    <Separator orientation="vertical" />
                    <Muted>{tChoice('cloning.ui.detected_columns', columnCount)}</Muted>
                </div>
            </div>

            <CardFrame innerPadding={false}>
                {tables.length > 0 && (
                    <SmallSideBarProvider pages={tables}>
                        <div className="flex h-full w-full flex-col overflow-hidden p-0 md:flex-row">
                            <SmallSideBar
                                searchBar
                                searchPlaceholder={t('tables.search_table')}
                                className="max-h-96 bg-transparent px-1 py-1"
                            />
                            <SmallSideBarContent className="max-h-96 p-0" />
                        </div>
                    </SmallSideBarProvider>
                )}
            </CardFrame>
        </div>
    );
};

/**
 * The anonymisation step: the cloning keeps every value, unless the user asks for the automatic anonymisation, which
 * reads the source to recognize its personal data and propose their transformation.
 */
const TablesAnonymisation = () => {
    const { t } = useLaravelReactI18n();
    const loader = useHttp<null, { data: CloningClientPayload }>();
    const loadPayload = useCloningStore((state) => state.loadPayload);
    const cloningPayload = useCloningStore((state) => state.originalPayload);
    const projectId = useTempProjectStore((state) => state.tmpProject?.id);

    const loadAutomaticAnonymisation = () => {
        if (!projectId) {
            return;
        }

        loader
            .get(`/projects/${projectId}/cloning/anonymisation`, {
                onSuccess: (response) => loadPayload(response.data),
            })
            .catch(() => null);
    };

    const error = (loader.errors as Record<string, string | undefined>).connection;

    return (
        <div className="flex flex-col gap-4">
            {cloningPayload ? (
                <TablesAnonymisationContent cloningPayload={cloningPayload} />
            ) : (
                <CardFrame>
                    <EmptyState
                        icon={DatabaseBackupIcon}
                        title={t('cloning.ui.keep_all_title')}
                        description={t('cloning.ui.keep_all_description')}
                        actions={[
                            {
                                label: t('cloning.ui.automatic_anonymisation'),
                                icon: ScanSearchIcon,
                                tooltip: t('cloning.ui.automatic_anonymisation_tooltip'),
                                processing: loader.processing,
                                disabled: loader.processing || !projectId,
                                onClick: loadAutomaticAnonymisation,
                            },
                        ]}
                    />
                </CardFrame>
            )}

            {error && !cloningPayload && (
                <Alert title={t('cloning.ui.payload_failed')} message={error} variant="destructive" />
            )}
        </div>
    );
};

export default TablesAnonymisation;
