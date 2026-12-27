import { Head, router } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import {
    DatabaseIcon,
    DatabaseZapIcon,
    EraserIcon,
    PlusIcon,
    SquareTerminalIcon,
    Table2Icon,
    Trash2Icon,
} from 'lucide-react';
import { Activity, useEffect, useState } from 'react';
import { useDefaultLayout } from 'react-resizable-panels';
import { toast } from 'sonner';
import AlertDialog from '@/components/alert-dialog';
import { EmptyState } from '@/components/empty-state';
import type { TableRequestError } from '@/components/tables/api';
import { requestTableData } from '@/components/tables/api';
import QueryConsole from '@/components/tables/console/query-console';
import TableDesigner from '@/components/tables/designer/table-designer';
import ExportDialog from '@/components/tables/dialogs/export-dialog';
import ImportDialog from '@/components/tables/dialogs/import-dialog';
import TableNameDialog from '@/components/tables/dialogs/table-name-dialog';
import { tableEndpoint, tablesUrl, tableUrl } from '@/components/tables/routes';
import TableList from '@/components/tables/table-list';
import type { TableAction } from '@/components/tables/table-list';
import TableTabs from '@/components/tables/table-tabs';
import type { TableStructure, TableSummary, TableView } from '@/components/tables/types';
import { DEFAULT_VIEW, parseViewQuery } from '@/components/tables/view';
import Workspace from '@/components/tables/workspace';
import type { TableFocus } from '@/components/tables/workspace';
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from '@/components/ui/resizable';
import { usePrivileges } from '@/hooks/use-privileges';
import { useValueAsRef } from '@/hooks/use-value-as-ref';
import { formatInteger } from '@/lib/intl';
import { registerProjectWork } from '@/lib/project-activity';
import { createTableChangesStore, pendingChangesCount, TableChangesContext } from '@/store/use-table-changes-store';
import type { TableChangesStore } from '@/store/use-table-changes-store';
import { createTableGridStore, TableGridContext } from '@/store/use-table-grid-store';
import type { TableGridStore } from '@/store/use-table-grid-store';
import type { Project } from '@/types/models/project';

type Props = {
    project: Project;
    tables: TableSummary[];
    table: string | null;
    structure: TableStructure | null;
    /**
     * Why the database could not be read, when it doesn't answer: the list of tables is then empty.
     */
    connectionError: string | null;
    /**
     * The columns of every table, completed in the consoles once deferred.
     */
    completion?: Record<string, string[]>;
};

/**
 * A tab of a table owns the stores of its changes and of its grid: they live as long as the tab.
 */
type OpenTab =
    | {
          id: string;
          kind: 'table';
          table: string;
          initialView: TableView;
          focus: TableFocus | null;
          /**
           * Changes when the rows of the table changed outside its tab, once it is emptied.
           */
          dataVersion: number;
          changes: TableChangesStore;
          grid: TableGridStore;
      }
    | { id: string; kind: 'console'; number: number; initialSql: string };

type Dialog =
    | { type: 'designer'; table: string | null }
    | { type: 'name'; mode: 'rename' | 'duplicate'; table: string }
    | { type: 'export'; tables?: string[] }
    | { type: 'import'; table: string | null }
    | null;

/**
 * The tables opened in tabs are remembered for the next visit of the project.
 */
const tabsKey = (projectId: string) => `opendb:table-tabs:${projectId}`;

let tabSequence = 0;

const newTabId = (kind: OpenTab['kind']) => `${kind}-${Date.now().toString(36)}-${++tabSequence}`;

const tableTab = (
    table: string,
    initialView: TableView = DEFAULT_VIEW,
    focus: Omit<TableFocus, 'nonce'> | null = null,
): OpenTab => {
    const id = newTabId('table');

    return {
        id,
        kind: 'table',
        table,
        initialView,
        focus: focus ? { ...focus, nonce: Date.now() } : null,
        dataVersion: 0,
        changes: createTableChangesStore(id),
        grid: createTableGridStore(),
    };
};

function restoreTabs(projectId: string, tables: TableSummary[], current: string | null): OpenTab[] {
    let remembered: string[] = [];

    try {
        remembered = JSON.parse(localStorage.getItem(tabsKey(projectId)) ?? '[]');
    } catch {
        // Without storage, only the table of the address opens.
    }

    const names = new Set(tables.map((table) => table.name));
    const opened = [...new Set(remembered)].filter((name) => names.has(name));

    if (current && !opened.includes(current)) {
        opened.push(current);
    }

    return opened.map((name) =>
        tableTab(name, name === current ? parseViewQuery(window.location.search) : DEFAULT_VIEW),
    );
}

/**
 * The Tables page: the tables of the database in a tree, the ones opened in tabs that keep their state, each with its
 * rows, its structure and its definition, consoles to run SQL, and the tables created and changed by hand.
 */
export default function TablesIndex({ project, tables, table, structure, connectionError, completion }: Props) {
    const { t, tChoice } = useLaravelReactI18n();
    // What the privileges of the user refuse on the whole database is left out, like the server would refuse it.
    const { canOnProject, canSomewhere } = usePrivileges();
    const canCreateTable = canOnProject('create');
    const [tabs, setTabs] = useState<OpenTab[]>(() => restoreTabs(project.id, tables, table));
    const [activeId, setActiveId] = useState<string | null>(
        () => tabs.find((tab) => tab.kind === 'table' && tab.table === table)?.id ?? tabs[0]?.id ?? null,
    );
    const [schemaVersion, setSchemaVersion] = useState(0);
    const [addressVersion, setAddressVersion] = useState(0);
    const [dialog, setDialog] = useState<Dialog>(null);

    const activeTab = tabs.find((tab) => tab.id === activeId) ?? null;
    const activeTable = activeTab?.kind === 'table' ? activeTab.table : null;
    const driver = project.driver_config?.driver_id ?? '';
    const tableNames = tables.map((item) => item.name);

    // Leaving the project loses the changes not applied yet: the user is told before.
    const tabsRef = useValueAsRef(tabs);

    useEffect(
        () =>
            registerProjectWork({
                describe: () => ({
                    changes: tabsRef.current.flatMap((tab) => {
                        const count = tab.kind === 'table' ? pendingChangesCount(tab.changes.getState()) : 0;

                        return tab.kind === 'table' && count > 0 ? [{ table: tab.table, count }] : [];
                    }),
                }),
            }),
        [tabsRef],
    );

    useEffect(() => {
        try {
            localStorage.setItem(
                tabsKey(project.id),
                JSON.stringify(tabs.flatMap((tab) => (tab.kind === 'table' ? [tab.table] : []))),
            );
        } catch {
            // The tabs are only remembered when the browser allows it.
        }
    }, [project.id, tabs]);

    // Inertia writes the address of the page once it is shown, after the tab restored on load gave its own: the
    // shown tab gives it back when Inertia is done.
    useEffect(() => router.on('navigate', () => setAddressVersion((version) => version + 1)), []);

    // Without a table shown, like in a console, the address shows the list of tables.
    useEffect(() => {
        if (!activeTable) {
            window.history.replaceState(window.history.state, '', tablesUrl(project.id));
        }
    }, [activeTable, project.id, addressVersion]);

    const openTable = (name: string, focus?: Omit<TableFocus, 'nonce'>) => {
        const existing = tabs.find((tab) => tab.kind === 'table' && tab.table === name);

        if (existing) {
            if (focus) {
                setTabs((current) =>
                    current.map((tab) =>
                        tab.id === existing.id && tab.kind === 'table'
                            ? { ...tab, focus: { ...focus, nonce: Date.now() } }
                            : tab,
                    ),
                );
            }

            setActiveId(existing.id);

            return;
        }

        const tab = tableTab(name, focus ? { ...DEFAULT_VIEW, filters: focus.filters } : DEFAULT_VIEW, focus ?? null);

        setTabs((current) => {
            const index = current.findIndex((item) => item.id === activeId);

            return index < 0 ? [...current, tab] : [...current.slice(0, index + 1), tab, ...current.slice(index + 1)];
        });
        setActiveId(tab.id);
    };

    const openConsole = (initialSql = '') => {
        const count = tabs.filter((tab) => tab.kind === 'console').length;
        const tab: OpenTab = { id: newTabId('console'), kind: 'console', number: count + 1, initialSql };

        setTabs((current) => [...current, tab]);
        setActiveId(tab.id);
    };

    /**
     * Read the tables of the database again, and the columns the consoles complete, once a statement changed them,
     * then give the address back to the shown tab. What follows the change, like opening the table created, waits for
     * the new list: a tab is never shown for a table the list does not have yet.
     */
    const reloadTables = (then?: () => void) =>
        router.reload({
            only: ['tables', 'completion'],
            onSuccess: () => {
                setSchemaVersion((version) => version + 1);
                then?.();
            },
            onFinish: () => setAddressVersion((version) => version + 1),
        });

    /**
     * Close the tabs, after the user agreed to lose the changes some of them have not applied.
     */
    const closeTabs = async (ids: string[]) => {
        const pending = tabs
            .filter((tab) => ids.includes(tab.id))
            .map((tab) => ({ tab, count: tab.kind === 'table' ? pendingChangesCount(tab.changes.getState()) : 0 }))
            .filter(({ count }) => count > 0);

        if (pending.length > 0) {
            const confirmed = await AlertDialog.call({
                title: t('tables.discard.title'),
                description: tChoice(
                    'tables.discard.description',
                    pending.reduce((total, item) => total + item.count, 0),
                    { tables: pending.map(({ tab }) => (tab.kind === 'table' ? tab.table : '')).join(', ') },
                ),
                icon: Trash2Icon,
                variant: 'destructive',
                confirmText: t('tables.discard.confirm'),
                cancelText: t('tables.discard.keep_open'),
            });

            if (!confirmed) {
                return;
            }
        }

        removeTabs(ids);
    };

    const removeTabs = (ids: string[]) => {
        if (activeId && ids.includes(activeId)) {
            const index = tabs.findIndex((tab) => tab.id === activeId);
            const next =
                tabs.slice(index + 1).find((tab) => !ids.includes(tab.id)) ??
                tabs
                    .slice(0, index)
                    .reverse()
                    .find((tab) => !ids.includes(tab.id));

            setActiveId(next?.id ?? null);
        }

        setTabs((current) => current.filter((tab) => !ids.includes(tab.id)));
    };

    /**
     * The tab of a table renamed follows it under its new name.
     */
    const retarget = (from: string, to: string) =>
        setTabs((current) =>
            current.map((tab) => (tab.kind === 'table' && tab.table === from ? { ...tab, table: to } : tab)),
        );

    /**
     * The rows of the table are read again in its tab, once they changed outside it; those of every table without one.
     */
    const touchRows = (name: string | null) =>
        setTabs((current) =>
            current.map((tab) =>
                tab.kind === 'table' && (name === null || tab.table === name)
                    ? { ...tab, dataVersion: tab.dataVersion + 1 }
                    : tab,
            ),
        );

    /**
     * The address must not name a table that changed its name or no longer exists when the list is read again.
     */
    const forgetTableAddress = () => window.history.replaceState(window.history.state, '', tablesUrl(project.id));

    const runAction = async (action: TableAction, name: string) => {
        switch (action) {
            case 'open':
                openTable(name);

                return;
            case 'design':
                setDialog({ type: 'designer', table: name });

                return;
            case 'rename':
            case 'duplicate':
                setDialog({ type: 'name', mode: action, table: name });

                return;
            case 'import':
                setDialog({ type: 'import', table: name });

                return;
            case 'export':
                setDialog({ type: 'export', tables: [name] });

                return;
            case 'truncate': {
                const confirmed = await AlertDialog.call({
                    title: t('tables.truncate.title', { table: name }),
                    description: t('tables.truncate.description'),
                    icon: EraserIcon,
                    variant: 'destructive',
                    confirmText: t('tables.truncate.confirm'),
                    cancelText: t('common.cancel'),
                });

                if (!confirmed) {
                    return;
                }

                try {
                    const { deleted } = await requestTableData<{ deleted: number }>(
                        'post',
                        tableEndpoint(project.id, name, 'truncate'),
                    );

                    toast.success(t('tables.truncate.done', { table: name }), {
                        description: tChoice('tables.truncate.deleted_rows', deleted, {
                            count: formatInteger(deleted),
                        }),
                    });
                    touchRows(name);
                } catch (exception) {
                    toast.error(t('tables.truncate.failed', { table: name }), {
                        description: (exception as TableRequestError).first(),
                    });
                }

                return;
            }
            case 'drop': {
                const confirmed = await AlertDialog.call({
                    title: t('tables.drop.title', { table: name }),
                    description: t('tables.drop.description'),
                    icon: Trash2Icon,
                    variant: 'destructive',
                    confirmText: t('tables.drop.confirm'),
                    cancelText: t('common.cancel'),
                });

                if (!confirmed) {
                    return;
                }

                try {
                    await requestTableData('delete', tableUrl(project.id, name));

                    toast.success(t('tables.drop.done', { table: name }));
                    forgetTableAddress();
                    removeTabs(tabs.filter((tab) => tab.kind === 'table' && tab.table === name).map((tab) => tab.id));
                    reloadTables();
                } catch (exception) {
                    toast.error(t('tables.drop.failed', { table: name }), {
                        description: (exception as TableRequestError).first(),
                    });
                }
            }
        }
    };

    const { defaultLayout, onLayoutChanged } = useDefaultLayout({
        id: 'project-tables-layout',
        storage: localStorage,
        panelIds: ['tables-list', 'tables-workspace'],
    });

    const tabTitle = (tab: OpenTab): string =>
        tab.kind === 'table'
            ? tab.table
            : tab.number === 1
              ? t('tables.console.title')
              : t('tables.console.numbered_title', { number: tab.number });

    if (connectionError !== null) {
        return (
            <>
                <Head title={t('projects.menu.tables')} />
                <div className="flex h-full items-center justify-center rounded-lg border bg-background p-6">
                    <EmptyState
                        icon={DatabaseZapIcon}
                        title={t('projects.settings.database_unreachable')}
                        description={connectionError}
                    />
                </div>
            </>
        );
    }

    return (
        <>
            <Head title={activeTab ? tabTitle(activeTab) : t('projects.menu.tables')} />

            <ResizablePanelGroup
                orientation="horizontal"
                defaultLayout={defaultLayout}
                onLayoutChanged={onLayoutChanged}
                className="h-full min-h-0 w-full gap-1"
            >
                <ResizablePanel
                    id="tables-list"
                    defaultSize="272px"
                    minSize="200px"
                    maxSize="460px"
                    className="overflow-hidden rounded-lg border bg-sidebar"
                >
                    <TableList
                        projectId={project.id}
                        tables={tables}
                        current={activeTable}
                        openTables={tabs.flatMap((tab) => (tab.kind === 'table' ? [tab.table] : []))}
                        schemaVersion={schemaVersion}
                        onOpen={openTable}
                        onAction={runAction}
                        onCreateTable={canCreateTable ? () => setDialog({ type: 'designer', table: null }) : undefined}
                        onOpenConsole={() => openConsole()}
                        onImport={canSomewhere('import') ? () => setDialog({ type: 'import', table: null }) : undefined}
                        onExport={canSomewhere('export') ? () => setDialog({ type: 'export' }) : undefined}
                    />
                </ResizablePanel>
                <ResizableHandle withHandle className="cursor-col-resize bg-transparent" />
                <ResizablePanel id="tables-workspace" className="flex min-w-0 flex-col">
                    <TableTabs
                        tabs={tabs.map((tab) => ({
                            id: tab.id,
                            kind: tab.kind,
                            title: tabTitle(tab),
                            changes: tab.kind === 'table' ? tab.changes : null,
                        }))}
                        activeId={activeId}
                        onSelect={setActiveId}
                        onClose={(id) => closeTabs([id])}
                        onCloseOthers={(id) => closeTabs(tabs.filter((tab) => tab.id !== id).map((tab) => tab.id))}
                        onCloseAll={() => closeTabs(tabs.map((tab) => tab.id))}
                    />

                    {tabs.map((tab) => {
                        const selected = tab.id === activeId;

                        return (
                            <Activity key={tab.id} mode={selected ? 'visible' : 'hidden'}>
                                <div className="flex min-h-0 flex-1 flex-col">
                                    {tab.kind === 'console' ? (
                                        <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-lg rounded-t-none border bg-background">
                                            <QueryConsole
                                                projectId={project.id}
                                                driver={driver}
                                                tables={tableNames}
                                                completion={completion}
                                                initialSql={tab.initialSql}
                                                onSchemaChanged={() => reloadTables()}
                                            />
                                        </div>
                                    ) : tableNames.includes(tab.table) ? (
                                        <TableChangesContext.Provider value={tab.changes}>
                                            <TableGridContext.Provider value={tab.grid}>
                                                <Workspace
                                                    projectId={project.id}
                                                    driver={driver}
                                                    table={tab.table}
                                                    agentAccessEnabled={
                                                        tables.find((item) => item.name === tab.table)
                                                            ?.agentAccessEnabled ?? true
                                                    }
                                                    initialView={tab.initialView}
                                                    initialStructure={tab.table === table ? structure : null}
                                                    active={selected}
                                                    focus={tab.focus}
                                                    schemaVersion={schemaVersion}
                                                    dataVersion={tab.dataVersion}
                                                    addressVersion={addressVersion}
                                                    onOpenTable={openTable}
                                                    onAction={runAction}
                                                    onOpenConsole={openConsole}
                                                    onSchemaChanged={() => reloadTables()}
                                                />
                                            </TableGridContext.Provider>
                                        </TableChangesContext.Provider>
                                    ) : (
                                        <div className="flex flex-1 items-center justify-center rounded-lg rounded-t-none border bg-background p-6">
                                            <EmptyState
                                                icon={Table2Icon}
                                                title={t('tables.missing.title')}
                                                description={t('tables.missing.description', { table: tab.table })}
                                                actions={[
                                                    {
                                                        label: t('tables.missing.close_tab'),
                                                        variant: 'outline',
                                                        onClick: () => removeTabs([tab.id]),
                                                    },
                                                ]}
                                            />
                                        </div>
                                    )}
                                </div>
                            </Activity>
                        );
                    })}

                    {tabs.length === 0 && (
                        <div className="flex flex-1 items-center justify-center rounded-lg border bg-background p-6">
                            <EmptyState
                                icon={tables.length ? Table2Icon : DatabaseIcon}
                                title={tables.length ? t('tables.empty.choose') : t('tables.empty.none')}
                                description={
                                    tables.length
                                        ? tChoice('tables.empty.choose_description', tables.length, {
                                              count: formatInteger(tables.length),
                                          })
                                        : t('tables.empty.none_description')
                                }
                                actions={[
                                    ...(tables.length
                                        ? [
                                              {
                                                  label: t('tables.empty.open', { table: tables[0].name }),
                                                  variant: 'outline' as const,
                                                  onClick: () => openTable(tables[0].name),
                                              },
                                          ]
                                        : []),
                                    ...(canCreateTable
                                        ? [
                                              {
                                                  label: t('tables.create'),
                                                  icon: PlusIcon,
                                                  variant: tables.length ? ('ghost' as const) : ('default' as const),
                                                  onClick: () => setDialog({ type: 'designer', table: null }),
                                              },
                                          ]
                                        : []),
                                    {
                                        label: t('tables.list.open_console'),
                                        icon: SquareTerminalIcon,
                                        variant: 'ghost' as const,
                                        onClick: () => openConsole(),
                                    },
                                ]}
                            />
                        </div>
                    )}
                </ResizablePanel>
            </ResizablePanelGroup>

            {dialog?.type === 'designer' && (
                <TableDesigner
                    projectId={project.id}
                    driver={driver}
                    tables={tableNames}
                    table={dialog.table}
                    onClose={() => setDialog(null)}
                    onDone={(name) => {
                        const previous = dialog.table;

                        setDialog(null);

                        if (previous !== null && previous !== name) {
                            forgetTableAddress();
                        }

                        reloadTables(() => {
                            if (previous === null) {
                                openTable(name);
                            } else if (previous !== name) {
                                retarget(previous, name);
                            }
                        });
                    }}
                />
            )}

            {dialog?.type === 'name' && (
                <TableNameDialog
                    projectId={project.id}
                    table={dialog.table}
                    mode={dialog.mode}
                    onClose={() => setDialog(null)}
                    onDone={(name) => {
                        setDialog(null);

                        if (dialog.mode === 'rename') {
                            toast.success(t('tables.renamed', { from: dialog.table, to: name }));
                            forgetTableAddress();
                            reloadTables(() => retarget(dialog.table, name));
                        } else {
                            toast.success(t('tables.created', { table: name }));
                            reloadTables(() => openTable(name));
                        }
                    }}
                />
            )}

            {dialog?.type === 'export' && (
                <ExportDialog
                    projectId={project.id}
                    tables={tables}
                    initialTables={dialog.tables}
                    onClose={() => setDialog(null)}
                />
            )}

            {dialog?.type === 'import' && (
                <ImportDialog
                    projectId={project.id}
                    tables={tables}
                    table={dialog.table}
                    openTable={activeTable}
                    onClose={() => setDialog(null)}
                    onImported={(names) => {
                        if (names === null) {
                            reloadTables();
                            touchRows(null);
                        } else {
                            names.forEach(touchRows);
                        }
                    }}
                />
            )}
        </>
    );
}
