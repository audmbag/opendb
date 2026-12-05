import { useVirtualizer } from '@tanstack/react-virtual';
import type { VirtualItem } from '@tanstack/react-virtual';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { ArrowDownIcon, ArrowUpIcon, ArrowUpRightIcon, KeyRoundIcon, LinkIcon } from 'lucide-react';
import React, { memo, useCallback, useEffect, useRef } from 'react';
import { ContextMenu, ContextMenuTrigger } from '@/components/ui/context-menu';
import { cn } from '@/lib/utils';
import { useTableGridApi, useTableGridStore } from '@/store/use-table-grid-store';
import type { CellValue } from '@/types/agent';
import type { Row, Sort, TableColumn } from '../types';
import { booleanOf, cellRawText, cellText, GUTTER_WIDTH, HEADER_HEIGHT, isNumeric, ROW_HEIGHT } from './format';
import GridContextMenu from './grid-context-menu';
import type { GridActions } from './grid-context-menu';

export type GridRow = {
    /**
     * Stable across pages and refreshes when the table has a primary key: the key of the row.
     */
    id: string;
    values: Row;
    number: number;
};

type Props = {
    columns: TableColumn[];
    rows: GridRow[];
    widths: number[];
    sorts: Sort[];
    loading: boolean;
    empty: React.ReactNode;
    onSort: (column: string, additive: boolean) => void;
    onResize: (column: string, width: number, persist: boolean) => void;
    actions: GridActions;
};

function HeaderCell({
    column,
    index,
    item,
    sort,
    sortRank,
    onSort,
    onResize,
}: {
    column: TableColumn;
    index: number;
    item: VirtualItem;
    sort: Sort | undefined;
    sortRank: number | null;
    onSort: Props['onSort'];
    onResize: Props['onResize'];
}) {
    const { t } = useLaravelReactI18n();
    const startResize = (event: React.PointerEvent<HTMLDivElement>) => {
        event.preventDefault();
        event.stopPropagation();

        const handle = event.currentTarget;
        const startX = event.clientX;
        const startWidth = item.size;
        let width = startWidth;

        handle.setPointerCapture(event.pointerId);

        const move = (moveEvent: PointerEvent) => {
            width = startWidth + moveEvent.clientX - startX;
            onResize(column.name, width, false);
        };

        const end = () => {
            onResize(column.name, width, true);
            handle.removeEventListener('pointermove', move);
            handle.removeEventListener('pointerup', end);
            handle.removeEventListener('pointercancel', end);
        };

        handle.addEventListener('pointermove', move);
        handle.addEventListener('pointerup', end);
        handle.addEventListener('pointercancel', end);
    };

    const SortIcon = sort?.direction === 'desc' ? ArrowDownIcon : ArrowUpIcon;

    return (
        <div
            role="columnheader"
            aria-colindex={index + 2}
            aria-sort={sort ? (sort.direction === 'asc' ? 'ascending' : 'descending') : undefined}
            className="group/header absolute top-0 flex h-full border-r border-b bg-muted/60 backdrop-blur-sm"
            style={{ left: item.start, width: item.size }}
        >
            <button
                type="button"
                onClick={(event) => onSort(column.name, event.shiftKey)}
                title={`${column.name}, ${column.db_type}${column.nullable ? `, ${t('tables.grid.nullable')}` : ''}\n${t('tables.grid.sort_hint')}`}
                className={cn(
                    'flex min-w-0 flex-1 items-center gap-1.5 px-2 text-left transition-colors hover:bg-muted',
                    isNumeric(column) && 'flex-row-reverse text-right',
                )}
            >
                {column.primary && (
                    <KeyRoundIcon
                        className="size-3.5 shrink-0 text-warning"
                        aria-label={t('tables.designer.columns.primary_key')}
                    />
                )}
                {!column.primary && column.references && (
                    <LinkIcon
                        className="size-3.5 shrink-0 text-muted-foreground"
                        aria-label={t('tables.list.foreign_key')}
                    />
                )}
                <span className="flex min-w-0 flex-col leading-tight">
                    <span className="truncate text-sm font-medium">{column.name}</span>
                    <span className="truncate font-mono text-[11px] text-muted-foreground">{column.db_type}</span>
                </span>
                {sort && (
                    <span
                        className={cn(
                            'ml-auto flex shrink-0 items-center text-foreground',
                            isNumeric(column) && 'mr-auto ml-0',
                        )}
                    >
                        <SortIcon className="size-3.5" />
                        {sortRank !== null && <span className="text-[11px] tabular-nums">{sortRank}</span>}
                    </span>
                )}
            </button>
            <div
                role="separator"
                aria-orientation="vertical"
                aria-label={`Redimensionner ${column.name}`}
                onPointerDown={startResize}
                className="absolute top-0 -right-1 z-10 h-full w-2 cursor-col-resize after:absolute after:inset-y-2 after:left-1/2 after:w-px after:bg-transparent after:transition-colors hover:after:bg-sidebar-primary"
            />
        </div>
    );
}

function CellContent({ column, value }: { column: TableColumn; value: CellValue }) {
    if (value === null) {
        return <span className="text-xs text-muted-foreground/70">NULL</span>;
    }

    if (column.kind === 'boolean') {
        const checked = booleanOf(value);

        return (
            <span className={cn('text-xs', checked ? 'text-foreground' : 'text-muted-foreground')}>
                {checked ? 'true' : 'false'}
            </span>
        );
    }

    if (column.kind === 'binary') {
        return <span className="text-xs text-muted-foreground">{String(value)}</span>;
    }

    return <span className={cn('truncate', column.kind === 'json' && 'font-mono text-xs')}>{cellText(value)}</span>;
}

const GridCell = memo(function GridCell({
    row,
    rowIndex,
    column,
    columnIndex,
    item,
    onFollow,
}: {
    row: GridRow;
    rowIndex: number;
    column: TableColumn;
    columnIndex: number;
    item: VirtualItem;
    onFollow: (row: GridRow, column: TableColumn) => void;
}) {
    const { t } = useLaravelReactI18n();
    // One boolean per cell, so that moving the selection renders only the cells it leaves and reaches.
    const active = useTableGridStore((state) => state.active?.row === rowIndex && state.active.column === columnIndex);

    const value = row.values[column.name] ?? null;
    const followable = column.references !== null && value !== null;

    return (
        <div
            role="gridcell"
            aria-colindex={columnIndex + 2}
            aria-selected={active}
            aria-readonly
            data-row={rowIndex}
            data-column={columnIndex}
            title={
                value !== null && typeof value === 'string' && value.length > 40
                    ? cellRawText(value).slice(0, 1000)
                    : undefined
            }
            className={cn(
                'absolute top-0 flex h-full items-center overflow-hidden border-r border-b border-border/50 px-2 text-sm whitespace-nowrap',
                isNumeric(column) && value !== null && 'justify-end tabular-nums',
                active && 'z-10 ring-2 ring-sidebar-primary ring-inset',
            )}
            style={{ left: item.start, width: item.size }}
        >
            {followable ? (
                <>
                    <span
                        className={cn(
                            'truncate underline decoration-muted-foreground/40 decoration-dotted underline-offset-4',
                            isNumeric(column) && 'ml-auto',
                        )}
                    >
                        {cellText(value)}
                    </span>
                    <button
                        type="button"
                        tabIndex={-1}
                        onMouseDown={(event) => {
                            event.preventDefault();
                            event.stopPropagation();
                        }}
                        onClick={(event) => {
                            event.stopPropagation();
                            onFollow(row, column);
                        }}
                        title={`${t('tables.grid.open_row_of', { table: column.references!.table })} (Ctrl+${t('shortcuts.keys.click')})`}
                        aria-label={t('tables.grid.open_row_of', { table: column.references!.table })}
                        className={cn(
                            'flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-muted hover:text-foreground',
                            isNumeric(column) ? 'ml-1' : 'ml-auto',
                        )}
                    >
                        <ArrowUpRightIcon className="size-3.5" />
                    </button>
                </>
            ) : (
                <CellContent column={column} value={value} />
            )}
        </div>
    );
});

function Gutter({ row, onOpen }: { row: GridRow; onOpen: () => void }) {
    const { t } = useLaravelReactI18n();

    return (
        <div
            className="sticky left-0 z-20 flex h-full shrink-0 items-center border-r border-b border-border/50 bg-background"
            style={{ width: GUTTER_WIDTH }}
        >
            <button
                type="button"
                onClick={onOpen}
                title={t('tables.grid.row_detail')}
                className="flex h-full min-w-0 flex-1 items-center justify-end pr-2 text-xs text-muted-foreground tabular-nums transition-colors hover:text-foreground"
            >
                {row.number}
            </button>
        </div>
    );
}

const GridRowView = memo(
    ({
        row,
        rowIndex,
        item,
        columns,
        virtualColumns,
        totalWidth,
        onOpen,
        onFollow,
    }: {
        row: GridRow;
        rowIndex: number;
        item: VirtualItem;
        columns: TableColumn[];
        virtualColumns: VirtualItem[];
        totalWidth: number;
        onOpen: (row: GridRow) => void;
        onFollow: (row: GridRow, column: TableColumn) => void;
    }) => (
        <div
            role="row"
            aria-rowindex={rowIndex + 2}
            className="absolute left-0 flex hover:bg-muted/40"
            style={{ top: item.start, height: ROW_HEIGHT, width: totalWidth }}
        >
            <Gutter row={row} onOpen={() => onOpen(row)} />
            {virtualColumns.map((columnItem) => (
                <GridCell
                    key={columnItem.key}
                    row={row}
                    rowIndex={rowIndex}
                    column={columns[columnItem.index]}
                    columnIndex={columnItem.index}
                    item={columnItem}
                    onFollow={onFollow}
                />
            ))}
        </div>
    ),
);

GridRowView.displayName = 'GridRowView';

/**
 * The rows of the table, drawn only where they are visible in both directions so that a page of 500 rows and
 * 80 columns scrolls as smoothly as a page of ten. It is driven by the keyboard like a spreadsheet: arrows and Tab
 * move, Enter opens the row, Ctrl+C copies.
 */
export default function DataGrid({ columns, rows, widths, sorts, loading, empty, onSort, onResize, actions }: Props) {
    // The virtualizers keep their state in a mutable instance that the compiler would memoize away.
    'use no memo';

    const scrollRef = useRef<HTMLDivElement>(null);
    const active = useTableGridStore((state) => state.active);
    const select = useTableGridStore((state) => state.select);
    const gridApi = useTableGridApi();

    // The virtualizers measure every row again when one of these functions changes: they only change with the data.
    const rowKey = useCallback((index: number) => rows[index].id, [rows]);
    const columnKey = useCallback((index: number) => columns[index].name, [columns]);
    const columnSize = useCallback((index: number) => widths[index], [widths]);
    const rowSize = useCallback(() => ROW_HEIGHT, []);
    const scrollElement = useCallback(() => scrollRef.current, []);

    const rowVirtualizer = useVirtualizer({
        count: rows.length,
        getScrollElement: scrollElement,
        estimateSize: rowSize,
        overscan: 10,
        paddingStart: HEADER_HEIGHT,
        scrollPaddingStart: HEADER_HEIGHT,
        getItemKey: rowKey,
    });

    const columnVirtualizer = useVirtualizer({
        horizontal: true,
        count: columns.length,
        getScrollElement: scrollElement,
        estimateSize: columnSize,
        overscan: 3,
        paddingStart: GUTTER_WIDTH,
        scrollPaddingStart: GUTTER_WIDTH,
        getItemKey: columnKey,
    });

    useEffect(() => {
        columnVirtualizer.measure();
    }, [widths, columnVirtualizer]);

    // A cell selected from outside the grid is brought into view.
    useEffect(
        () =>
            gridApi.subscribe((state, previous) => {
                if (state.active && state.active !== previous.active) {
                    rowVirtualizer.scrollToIndex(state.active.row, { align: 'auto' });
                    columnVirtualizer.scrollToIndex(state.active.column, { align: 'auto' });
                }
            }),
        [gridApi, rowVirtualizer, columnVirtualizer],
    );

    const virtualRows = rowVirtualizer.getVirtualItems();
    const virtualColumns = columnVirtualizer.getVirtualItems();
    const totalWidth = columnVirtualizer.getTotalSize();

    const moveTo = (row: number, column: number) => {
        select({
            row: Math.max(0, Math.min(rows.length - 1, row)),
            column: Math.max(0, Math.min(columns.length - 1, column)),
        });
    };

    // The rows are memoized: they receive callbacks that never change, which call the latest version of the grid.
    const latest = useRef({ openRow: actions.openRow, follow: actions.followReference });
    latest.current = { openRow: actions.openRow, follow: actions.followReference };
    const follow = useCallback((row: GridRow, column: TableColumn) => latest.current.follow(row, column), []);
    const openRow = useCallback((row: GridRow) => latest.current.openRow(row), []);

    const cellAt = (target: EventTarget): { row: number; column: number } | null => {
        const cell = (target as HTMLElement).closest<HTMLElement>('[data-row]');

        return cell ? { row: Number(cell.dataset.row), column: Number(cell.dataset.column) } : null;
    };

    const handleMouseDown = (event: React.MouseEvent) => {
        const position = cellAt(event.target);

        if (position && (event.ctrlKey || event.metaKey)) {
            const row = rows[position.row];
            const column = columns[position.column];

            if (column.references && (row.values[column.name] ?? null) !== null) {
                event.preventDefault();
                actions.followReference(row, column);

                return;
            }
        }

        if (position && (active?.row !== position.row || active.column !== position.column)) {
            select(position);
        }
    };

    const handleDoubleClick = (event: React.MouseEvent) => {
        const position = cellAt(event.target);

        if (position) {
            select(position);
            actions.openRow(rows[position.row]);
        }
    };

    const handleKeyDown = (event: React.KeyboardEvent) => {
        if (rows.length === 0 || columns.length === 0) {
            return;
        }

        const current = active ?? { row: 0, column: 0 };
        const pageRows = Math.max(
            1,
            Math.floor(((scrollRef.current?.clientHeight ?? 0) - HEADER_HEIGHT) / ROW_HEIGHT) - 1,
        );
        const modifier = event.ctrlKey || event.metaKey;

        const moves: Record<string, [number, number] | undefined> = {
            ArrowDown: [modifier ? rows.length - 1 : current.row + 1, current.column],
            ArrowUp: [modifier ? 0 : current.row - 1, current.column],
            ArrowRight: [current.row, modifier ? columns.length - 1 : current.column + 1],
            ArrowLeft: [current.row, modifier ? 0 : current.column - 1],
            Tab: [current.row, current.column + (event.shiftKey ? -1 : 1)],
            PageDown: [current.row + pageRows, current.column],
            PageUp: [current.row - pageRows, current.column],
            Home: [modifier ? 0 : current.row, 0],
            End: [modifier ? rows.length - 1 : current.row, columns.length - 1],
        };

        const move = moves[event.key];

        if (move) {
            event.preventDefault();
            moveTo(...move);

            return;
        }

        if (!active) {
            return;
        }

        if (event.key === 'Enter') {
            event.preventDefault();
            actions.openRow(rows[active.row]);
        } else if (event.key === 'Escape') {
            select(null);
        } else if (modifier && event.key.toLowerCase() === 'c') {
            event.preventDefault();
            actions.copyValue(rows[active.row], columns[active.column]);
        }
    };

    const activeRow = active ? rows[active.row] : undefined;
    const activeColumn = active ? columns[active.column] : undefined;

    return (
        <ContextMenu modal={false}>
            <div className="relative flex min-h-0 flex-1 flex-col">
                <ContextMenuTrigger asChild>
                    <div
                        ref={scrollRef}
                        role="grid"
                        aria-readonly
                        aria-rowcount={rows.length + 1}
                        aria-colcount={columns.length + 1}
                        aria-busy={loading}
                        tabIndex={0}
                        onKeyDown={handleKeyDown}
                        onMouseDown={handleMouseDown}
                        onDoubleClick={handleDoubleClick}
                        onContextMenu={(event) => {
                            const position = cellAt(event.target);

                            if (position) {
                                select(position);
                            } else {
                                event.preventDefault();
                            }
                        }}
                        className="relative min-h-0 flex-1 overflow-auto overscroll-contain [contain:layout_paint] outline-none select-none"
                    >
                        <div className="relative" style={{ width: totalWidth, height: rowVirtualizer.getTotalSize() }}>
                            <div
                                role="row"
                                aria-rowindex={1}
                                className="sticky top-0 z-30 flex"
                                style={{ height: HEADER_HEIGHT, width: totalWidth }}
                            >
                                <div
                                    className="sticky left-0 z-10 flex h-full shrink-0 items-center border-r border-b bg-muted"
                                    style={{ width: GUTTER_WIDTH }}
                                />
                                {virtualColumns.map((item) => {
                                    const column = columns[item.index];
                                    const sortIndex = sorts.findIndex((sort) => sort.column === column.name);

                                    return (
                                        <HeaderCell
                                            key={item.key}
                                            column={column}
                                            index={item.index}
                                            item={item}
                                            sort={sorts[sortIndex]}
                                            sortRank={sorts.length > 1 && sortIndex >= 0 ? sortIndex + 1 : null}
                                            onSort={onSort}
                                            onResize={onResize}
                                        />
                                    );
                                })}
                            </div>

                            {virtualRows.map((item) => (
                                <GridRowView
                                    key={item.key}
                                    row={rows[item.index]}
                                    rowIndex={item.index}
                                    item={item}
                                    columns={columns}
                                    virtualColumns={virtualColumns}
                                    totalWidth={totalWidth}
                                    onOpen={openRow}
                                    onFollow={follow}
                                />
                            ))}
                        </div>
                    </div>
                </ContextMenuTrigger>

                {loading && (
                    <div
                        className="pointer-events-none absolute inset-x-0 z-40 h-0.5 overflow-hidden"
                        style={{ top: HEADER_HEIGHT - 2 }}
                        aria-hidden
                    >
                        <div className="h-full w-1/3 animate-[table-loading_1.2s_ease-in-out_infinite] bg-sidebar-primary/70 motion-reduce:animate-none" />
                    </div>
                )}

                {rows.length === 0 && !loading && (
                    <div
                        className="pointer-events-none absolute inset-x-0 bottom-0 flex justify-center p-10"
                        style={{ top: HEADER_HEIGHT }}
                    >
                        <div className="pointer-events-auto">{empty}</div>
                    </div>
                )}
            </div>

            {activeRow && activeColumn && <GridContextMenu row={activeRow} column={activeColumn} actions={actions} />}
        </ContextMenu>
    );
}
