import { useLaravelReactI18n } from 'laravel-react-i18n';
import { ArrowUpRightIcon, CopyIcon, FileJsonIcon, FilterIcon, FilterXIcon, PanelRightOpenIcon } from 'lucide-react';
import {
    ContextMenuContent,
    ContextMenuItem,
    ContextMenuSeparator,
    ContextMenuShortcut,
} from '@/components/ui/context-menu';
import type { CellValue } from '@/types/agent';
import type { TableColumn } from '../types';
import type { GridRow } from './data-grid';

export type GridActions = {
    copyValue: (row: GridRow, column: TableColumn) => void;
    copyRow: (row: GridRow) => void;
    filterByValue: (column: TableColumn, value: CellValue, exclude: boolean) => void;
    openRow: (row: GridRow) => void;
    followReference: (row: GridRow, column: TableColumn) => void;
};

type Props = {
    row: GridRow;
    column: TableColumn;
    actions: GridActions;
};

/**
 * What can be done with the selected cell and its row, opened by a right click.
 */
export default function GridContextMenu({ row, column, actions }: Props) {
    const { t } = useLaravelReactI18n();
    const value = row.values[column.name] ?? null;
    const filterable = column.kind !== 'binary';

    return (
        <ContextMenuContent className="w-60" onCloseAutoFocus={(event) => event.preventDefault()}>
            <ContextMenuItem onSelect={() => actions.copyValue(row, column)}>
                <CopyIcon />
                {t('tables.grid.copy_value')}
                <ContextMenuShortcut>Ctrl+C</ContextMenuShortcut>
            </ContextMenuItem>
            <ContextMenuItem onSelect={() => actions.copyRow(row)}>
                <FileJsonIcon />
                {t('tables.grid.copy_row')}
            </ContextMenuItem>

            {filterable && (
                <>
                    <ContextMenuSeparator />
                    <ContextMenuItem onSelect={() => actions.filterByValue(column, value, false)}>
                        <FilterIcon />
                        {value === null ? t('tables.grid.filter_nulls') : t('tables.grid.filter_value')}
                    </ContextMenuItem>
                    <ContextMenuItem onSelect={() => actions.filterByValue(column, value, true)}>
                        <FilterXIcon />
                        {value === null ? t('tables.grid.exclude_nulls') : t('tables.grid.exclude_value')}
                    </ContextMenuItem>
                </>
            )}

            <ContextMenuSeparator />
            {column.references && value !== null && (
                <ContextMenuItem onSelect={() => actions.followReference(row, column)}>
                    <ArrowUpRightIcon />
                    {t('tables.grid.open_in', { table: column.references.table })}
                    <ContextMenuShortcut>Ctrl+{t('shortcuts.keys.click')}</ContextMenuShortcut>
                </ContextMenuItem>
            )}
            <ContextMenuItem onSelect={() => actions.openRow(row)}>
                <PanelRightOpenIcon />
                {t('tables.grid.see_detail')}
                <ContextMenuShortcut>{t('shortcuts.keys.enter')}</ContextMenuShortcut>
            </ContextMenuItem>
        </ContextMenuContent>
    );
}
