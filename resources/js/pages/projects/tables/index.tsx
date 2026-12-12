import { Head, router } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { DatabaseIcon, DatabaseZapIcon, SquareTerminalIcon, Table2Icon, Trash2Icon } from 'lucide-react';
import { Activity, useEffect, useState } from 'react';
import { useDefaultLayout } from 'react-resizable-panels';
import AlertDialog from '@/components/alert-dialog';
import { EmptyState } from '@/components/empty-state';
import QueryConsole from '@/components/tables/console/query-console';
import { tablesUrl } from '@/components/tables/routes';
import TableList from '@/components/tables/table-list';
import TableTabs from '@/components/tables/table-tabs';
import type { TableStructure, TableSummary, TableView } from '@/components/tables/types';
import { DEFAULT_VIEW, parseViewQuery } from '@/components/tables/view';
import Workspace from '@/components/tables/workspace';
import type { TableFocus } from '@/components/tables/workspace';
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from '@/components/ui/resizable';
import { formatInteger } from '@/lib/intl';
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
          changes: TableChangesStore;
          grid: TableGridStore;
      }
    | { id: string; kind: 'console'; number: number; initialSql: string };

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
 * rows, its structure and its definition, and consoles to run SQL.
 */
export default function TablesIndex({ project, tables, table, structure, connectionError, completion }: Props) {
    const { t, tChoice } = useLaravelReactI18n();
    const [tabs, setTabs] = useState<OpenTab[]>(() => restoreTabs(project.id, tables, table));
    const [activeId, setActiveId] = useState<string | null>(
        () => tabs.find((tab) => tab.kind === 'table' && tab.table === table)?.id ?? tabs[0]?.id ?? null,
    );
    const [schemaVersion, setSchemaVersion] = useState(0);

    const activeTab = tabs.find((tab) => tab.id === activeId) ?? null;
    const activeTable = activeTab?.kind === 'table' ? activeTab.table : null;
    const driver = project.driver_config?.driver_id ?? '';
    const tableNames = tables.map((item) => item.name);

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

    // Without a table shown, like in a console, the address shows the list of tables.
    useEffect(() => {
        if (!activeTable) {
            window.history.replaceState(window.history.state, '', tablesUrl(project.id));
        }
    }, [activeTable, project.id]);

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
     * Read the tables of the database again, and the columns the consoles complete, once a statement changed them.
     */
    const reloadTables = () => {
        setSchemaVersion((version) => version + 1);
        router.reload({ only: ['tables', 'completion'] });
    };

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
                        onOpenConsole={() => openConsole()}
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
                                                onSchemaChanged={reloadTables}
                                            />
                                        </div>
                                    ) : (
                                        <TableChangesContext.Provider value={tab.changes}>
                                            <TableGridContext.Provider value={tab.grid}>
                                                <Workspace
                                                    projectId={project.id}
                                                    driver={driver}
                                                    table={tab.table}
                                                    initialView={tab.initialView}
                                                    initialStructure={tab.table === table ? structure : null}
                                                    active={selected}
                                                    focus={tab.focus}
                                                    onOpenTable={openTable}
                                                    onOpenConsole={openConsole}
                                                />
                                            </TableGridContext.Provider>
                                        </TableChangesContext.Provider>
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
        </>
    );
}
