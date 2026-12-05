import { useLaravelReactI18n } from 'laravel-react-i18n';
import { FilterIcon, RefreshCwIcon, SearchXIcon, Table2Icon, XIcon } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useDefaultLayout } from 'react-resizable-panels';
import { toast } from 'sonner';
import { describeKey } from '@/components/ai/artifacts/record/format';
import type { RecordLocation } from '@/components/ai/artifacts/record/format';
import { EmptyState } from '@/components/empty-state';
import Button from '@/components/form/button';
import DataGrid from '@/components/tables/data-grid/data-grid';
import type { GridRow } from '@/components/tables/data-grid/data-grid';
import { cellRawText } from '@/components/tables/data-grid/format';
import type { GridActions } from '@/components/tables/data-grid/grid-context-menu';
import { useColumnWidths } from '@/components/tables/data-grid/use-column-widths';
import DefinitionView from '@/components/tables/definition-view';
import FilterBar, { createFilter } from '@/components/tables/filter-bar';
import { buildGridRows, keyOf } from '@/components/tables/grid-rows';
import PaginationBar from '@/components/tables/pagination-bar';
import RecordPanel from '@/components/tables/record-panel';
import { tablesUrl } from '@/components/tables/routes';
import StructureView from '@/components/tables/structure-view';
import type { Filter, FilterMatch, TableStructure, TableView } from '@/components/tables/types';
import { useTableStructure } from '@/components/tables/use-table-structure';
import { newFilterId, nextSorts, viewQuery } from '@/components/tables/view';
import ViewQueryButton from '@/components/tables/view-query-button';
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from '@/components/ui/resizable';
import { Skeleton } from '@/components/ui/skeleton';
import { Tabs, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { useTableRowCount, useTableRows } from '@/hooks/use-table-rows';
import { formatInteger } from '@/lib/intl';
import { cn } from '@/lib/utils';
import { useTableGridApi } from '@/store/use-table-grid-store';
import type { RecordKey } from '@/types/agent';

/**
 * A request to show some rows of the table: the tab opens on them, for instance when a foreign key is followed.
 */
export type TableFocus = {
    nonce: number;
    filters: Filter[];
    /**
     * The row to open in the detail panel, once the structure tells it is designated by its primary key.
     */
    record: RecordKey | null;
};

type Props = {
    projectId: string;
    table: string;
    initialView: TableView;
    /**
     * The structure sent with the page, undefined while the page is still loading it.
     */
    initialStructure: TableStructure | null | undefined;
    /**
     * Whether the tab is the one shown: the hidden tabs keep their state but leave the address and the screen alone.
     */
    active: boolean;
    focus: TableFocus | null;
    onOpenTable: (table: string, focus?: Omit<TableFocus, 'nonce'>) => void;
};

type Tab = 'data' | 'structure' | 'definition';

/**
 * The tab of a table: its rows, filtered, sorted and paginated, its structure, its definition, and the detail of one of
 * its rows with the rows it is linked to.
 */
export default function Workspace({
    projectId,
    table,
    initialView,
    initialStructure,
    active,
    focus,
    onOpenTable,
}: Props) {
    const { t, tChoice } = useLaravelReactI18n();
    const [view, setView] = useState<TableView>(initialView);
    const [refreshKey, setRefreshKey] = useState(0);
    const structure = useTableStructure(projectId, table, initialStructure, 0);
    const [tab, setTab] = useState<Tab>('data');
    const [record, setRecord] = useState<RecordLocation | null>(null);
    const [filtersOpen, setFiltersOpen] = useState(() => view.filters.length > 0);
    const gridApi = useTableGridApi();

    const rowsState = useTableRows(projectId, table, view, refreshKey);
    const count = useTableRowCount(projectId, table, view, refreshKey);

    const columns = useMemo(() => structure?.columns ?? [], [structure]);
    const primaryKey = useMemo(() => structure?.primaryKey ?? [], [structure]);
    const { widths, resize } = useColumnWidths(projectId, table, columns);

    // The address keeps the view of the shown tab, so a reload or a shared link opens the same rows.
    useEffect(() => {
        if (!active) {
            return;
        }

        window.history.replaceState(window.history.state, '', tablesUrl(projectId, table, viewQuery(view)));
    }, [active, projectId, table, view]);

    // Row numbers change meaning with the page: the selection would point at another row.
    useEffect(() => {
        gridApi.getState().select(null);
    }, [gridApi, view.page, view.perPage, view.sorts, view.filters]);

    // A followed reference shows the rows it points at, and the row itself once it is known to be its primary key.
    const appliedFocus = useRef<number | null>(null);
    const pendingRecord = useRef<RecordKey | null>(null);

    useEffect(() => {
        if (!focus || appliedFocus.current === focus.nonce) {
            return;
        }

        appliedFocus.current = focus.nonce;
        pendingRecord.current = focus.record;
        setView((current) => ({ ...current, filters: focus.filters, match: 'all', page: 1 }));
        setFiltersOpen(focus.filters.length > 0);
        setTab('data');
    }, [focus]);

    useEffect(() => {
        const key = pendingRecord.current;

        if (!key || !structure) {
            return;
        }

        pendingRecord.current = null;

        const columnsOfKey = Object.keys(key);

        if (
            columnsOfKey.length === structure.primaryKey.length &&
            columnsOfKey.every((column) => structure.primaryKey.includes(column))
        ) {
            setRecord({ table, key });
        }
    }, [structure, focus, table]);

    const changeView = (next: Partial<TableView>) => setView((current) => ({ ...current, page: 1, ...next }));

    const changeFilters = (filters: Filter[], match: FilterMatch) => changeView({ filters, match });

    const page = rowsState.page;
    const offset = ((page?.page ?? view.page) - 1) * (page?.perPage ?? view.perPage);

    const gridRows = useMemo<GridRow[]>(
        () => buildGridRows(page?.rows ?? [], offset, primaryKey),
        [page, primaryKey, offset],
    );

    const actions: GridActions = {
        copyValue: (row, column) => {
            navigator.clipboard.writeText(cellRawText(row.values[column.name] ?? null)).catch(() => null);
        },
        copyRow: (row) => {
            navigator.clipboard
                .writeText(JSON.stringify(row.values, null, 2))
                .then(() => toast.success(t('tables.workspace.row_copied'), { duration: 1500 }))
                .catch(() => null);
        },
        filterByValue: (column, value, exclude) => {
            const filter: Filter =
                value === null
                    ? {
                          id: newFilterId(),
                          column: column.name,
                          operator: exclude ? 'is_not_null' : 'is_null',
                          value: null,
                      }
                    : {
                          id: newFilterId(),
                          column: column.name,
                          operator: exclude ? '!=' : '=',
                          value: cellRawText(value),
                      };

            changeView({ filters: [...view.filters, filter] });
            setFiltersOpen(true);
        },
        openRow: (row) => {
            if (primaryKey.length === 0) {
                toast.info(t('tables.workspace.row_without_key'));

                return;
            }

            setRecord({ table, key: keyOf(row.values, primaryKey) });
        },
        followReference: (row, column) => {
            const value = row.values[column.name] ?? null;

            if (!column.references || value === null) {
                return;
            }

            onOpenTable(column.references.table, {
                filters: [
                    { id: newFilterId(), column: column.references.column, operator: '=', value: cellRawText(value) },
                ],
                record: { [column.references.column]: value },
            });
        },
    };

    const activeFilters = view.filters.length;
    const panelTitle = record ? `${record.table}, ${describeKey(record.key)}` : '';

    const { defaultLayout, onLayoutChanged } = useDefaultLayout({
        id: 'project-tables-workspace',
        storage: localStorage,
        panelIds: record ? ['table-content', 'table-side-panel'] : ['table-content'],
    });

    return (
        <ResizablePanelGroup
            orientation="horizontal"
            defaultLayout={defaultLayout}
            onLayoutChanged={onLayoutChanged}
            className="min-h-0 flex-1 gap-2"
        >
            <ResizablePanel
                id="table-content"
                minSize="420px"
                className="flex min-w-0 flex-col overflow-hidden rounded-lg rounded-t-none border bg-background"
            >
                <header className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b px-3 pt-2.5">
                    <div className="flex min-w-0 items-baseline gap-2 pb-2.5">
                        <h1 className="truncate text-base font-medium">{table}</h1>
                        <span className="shrink-0 text-sm text-muted-foreground tabular-nums">
                            {count
                                ? tChoice(
                                      count.estimated ? 'tables.workspace.about_rows' : 'tables.counts.rows',
                                      count.total,
                                      { count: formatInteger(count.total) },
                                  )
                                : ''}
                        </span>
                    </div>

                    <Tabs value={tab} onValueChange={(value) => setTab(value as Tab)} className="self-end">
                        <TabsList variant="line" className="h-9">
                            <TabsTrigger value="data">{t('tables.workspace.tabs.data')}</TabsTrigger>
                            <TabsTrigger value="structure">{t('tables.workspace.tabs.structure')}</TabsTrigger>
                            <TabsTrigger value="definition">DDL</TabsTrigger>
                        </TabsList>
                    </Tabs>
                </header>

                {tab === 'data' && (
                    <>
                        <div className="flex flex-wrap items-start gap-2 border-b px-3 py-2">
                            <Button
                                variant={filtersOpen || activeFilters ? 'secondary' : 'outline'}
                                size="sm"
                                onClick={() => {
                                    if (activeFilters === 0 && columns.length) {
                                        changeView({ filters: [createFilter(columns)] });
                                        setFiltersOpen(true);
                                    } else {
                                        setFiltersOpen(!filtersOpen);
                                    }
                                }}
                                aria-expanded={filtersOpen}
                                disabled={!structure}
                            >
                                <FilterIcon />
                                {t('tables.filters.title')}
                                {activeFilters > 0 && <span className="tabular-nums">{activeFilters}</span>}
                            </Button>

                            <div className="ml-auto flex items-center gap-1">
                                <ViewQueryButton sql={page?.sql ?? null} active={active} />
                                <Button
                                    variant="ghost"
                                    size="icon-sm"
                                    onClick={() => setRefreshKey(refreshKey + 1)}
                                    aria-label={t('tables.workspace.reload_rows')}
                                    tooltip={t('tables.workspace.reload_rows')}
                                >
                                    <RefreshCwIcon
                                        className={cn(rowsState.loading && 'animate-spin motion-reduce:animate-none')}
                                    />
                                </Button>
                            </div>
                        </div>

                        {filtersOpen && structure && (
                            <FilterBar
                                columns={columns}
                                filters={view.filters}
                                match={view.match}
                                onChange={changeFilters}
                            />
                        )}

                        {rowsState.error ? (
                            <div className="flex flex-1 items-center justify-center p-6">
                                <EmptyState
                                    icon={SearchXIcon}
                                    title={t('tables.workspace.read_failed')}
                                    description={rowsState.error}
                                    actions={[
                                        {
                                            label: t('tables.workspace.clear_filters'),
                                            variant: 'outline',
                                            onClick: () => changeView({ filters: [], sorts: [] }),
                                        },
                                    ]}
                                />
                            </div>
                        ) : !structure ? (
                            <div className="flex flex-1 flex-col gap-px p-3">
                                {Array.from({ length: 12 }, (_, index) => (
                                    <Skeleton key={index} className="h-7" />
                                ))}
                            </div>
                        ) : (
                            <DataGrid
                                columns={columns}
                                rows={gridRows}
                                widths={widths}
                                sorts={view.sorts}
                                loading={rowsState.loading}
                                onSort={(column, additive) =>
                                    changeView({ sorts: nextSorts(view.sorts, column, additive) })
                                }
                                onResize={resize}
                                actions={actions}
                                empty={
                                    activeFilters ? (
                                        <EmptyState
                                            icon={SearchXIcon}
                                            title={t('tables.workspace.no_match')}
                                            description={t('tables.workspace.no_match_description')}
                                            actions={[
                                                {
                                                    label: t('tables.workspace.clear_filters'),
                                                    variant: 'outline',
                                                    onClick: () => changeFilters([], 'all'),
                                                },
                                            ]}
                                        />
                                    ) : (
                                        <EmptyState icon={Table2Icon} title={t('tables.workspace.empty')} />
                                    )
                                }
                            />
                        )}

                        <PaginationBar
                            page={view.page}
                            perPage={view.perPage}
                            rowsOnPage={page?.rows.length ?? 0}
                            hasMore={page?.hasMore ?? false}
                            count={count}
                            onPageChange={(next) => setView({ ...view, page: next })}
                            onPerPageChange={(perPage) => changeView({ perPage })}
                        />
                    </>
                )}

                {tab === 'structure' &&
                    (structure ? (
                        <StructureView structure={structure} onOpenTable={(next) => onOpenTable(next)} />
                    ) : (
                        <Skeleton className="m-4 h-64" />
                    ))}

                {tab === 'definition' && <DefinitionView projectId={projectId} table={table} />}
            </ResizablePanel>

            {record && (
                <>
                    <ResizableHandle withHandle className="cursor-col-resize bg-transparent" />
                    <ResizablePanel
                        id="table-side-panel"
                        defaultSize="420px"
                        minSize="340px"
                        maxSize="55%"
                        className="flex min-w-0 flex-col overflow-hidden rounded-lg rounded-t-none border bg-background"
                    >
                        <div className="flex items-center gap-2 border-b py-1.5 pr-1.5 pl-4">
                            <h2 className="min-w-0 flex-1 truncate text-sm font-medium" title={panelTitle}>
                                {panelTitle}
                            </h2>
                            <Button
                                variant="ghost"
                                size="icon-sm"
                                onClick={() => setRecord(null)}
                                aria-label={t('tables.workspace.close_panel')}
                            >
                                <XIcon />
                            </Button>
                        </div>

                        <RecordPanel projectId={projectId} location={record} />
                    </ResizablePanel>
                </>
            )}
        </ResizablePanelGroup>
    );
}
