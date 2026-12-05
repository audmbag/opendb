import { createContext, useContext } from 'react';
import { createStore, useStore } from 'zustand';
import type { StoreApi } from 'zustand';

export type GridPosition = { row: number; column: number };

export interface TableGridState {
    active: GridPosition | null;
    select: (position: GridPosition | null) => void;
}

export type TableGridStore = StoreApi<TableGridState>;

/**
 * The selected cell of the grid of one tab. Each cell reads only whether it is the active one, so moving the selection
 * renders two cells instead of the whole page.
 */
export const createTableGridStore = (): TableGridStore =>
    createStore<TableGridState>()((set) => ({
        active: null,
        select: (active) => set({ active }),
    }));

export const TableGridContext = createContext<TableGridStore | null>(null);

/**
 * The store of the grid of the current tab.
 */
export function useTableGridApi(): TableGridStore {
    const store = useContext(TableGridContext);

    if (!store) {
        throw new Error('useTableGridStore must be used within a table tab.');
    }

    return store;
}

export function useTableGridStore<T>(selector: (state: TableGridState) => T): T {
    return useStore(useTableGridApi(), selector);
}
