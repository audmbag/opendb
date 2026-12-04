import { create } from 'zustand';
import type {
    AvailableStrategy,
    CloningClientPayload,
    CloningDraft,
    ColumnTransformation,
    DetectedMatcher,
    FakerArgument,
    FakerCatalog,
    FakerMethodOption,
    KeyReference,
} from '@/components/cloning/cloning.types';
import { getLocale } from '@/hooks/use-locale';

export type ColumnKey = `${string}.${string}`;

export const columnKey = (table: string, column: string): ColumnKey => `${table}.${column}`;

export interface ColumnMeta {
    table: string;
    name: string;
    type: string;
    maxLength: number | null;
    detectedMatcher: DetectedMatcher | null;
    options: AvailableStrategy[];
    fakerCatalogKey: string | null;
    suggestedFakerMethod: FakerMethodOption | null;
    references: KeyReference | null;
    morphType: string | null;
}

/**
 * The transformation a column takes when its strategy is chosen: the suggested Faker method for a fake value.
 */
function defaultTransformationFor(strategy: AvailableStrategy, meta: ColumnMeta): ColumnTransformation {
    switch (strategy) {
        case 'keep':
            return { strategy: 'keep' };
        case 'null':
            return { strategy: 'null' };
        case 'remapping':
            return { strategy: 'remapping' };
        case 'static':
            return { strategy: 'static', value: '' };
        case 'hash':
            return { strategy: 'hash', algorithm: meta.maxLength === null || meta.maxLength >= 64 ? 'sha256' : 'md5' };
        case 'mask':
            return { strategy: 'mask', visibleChars: 4, maskChar: '*', preserveFormat: true };
        case 'fake': {
            const method = meta.suggestedFakerMethod ?? null;

            return method
                ? { strategy: 'fake', fakerMethod: method.fakerMethod, fakerArguments: [...method.fakerArguments] }
                : { strategy: 'fake', fakerMethod: '', fakerArguments: [] };
        }
    }
}

interface CloningState {
    /** The automatic anonymisation loaded from the server; until then, every value is kept. */
    originalPayload: CloningClientPayload | null;
    fakerCatalogs: Record<string, FakerCatalog>;
    meta: Record<ColumnKey, ColumnMeta>;
    initialValues: Record<ColumnKey, ColumnTransformation>;
    values: Record<ColumnKey, ColumnTransformation>;

    loadPayload: (payload: CloningClientPayload) => void;

    /** Forget the automatic anonymisation: the cloning keeps every value. */
    clear: () => void;

    setStrategy: (table: string, column: string, strategy: AvailableStrategy) => void;
    applyFakerMethod: (table: string, column: string, method: FakerMethodOption) => void;
    setFakerArgument: (table: string, column: string, index: number, value: FakerArgument) => void;
    setField: (table: string, column: string, field: string, value: unknown) => void;

    /** Give every column its proposed transformation back. */
    resetAll: () => void;

    buildDraft: () => CloningDraft;
}

const empty = {
    originalPayload: null,
    fakerCatalogs: {},
    meta: {},
    initialValues: {},
    values: {},
};

export const useCloningStore = create<CloningState>()((set, get) => {
    /** Change the transformation of one column, if it has one. */
    const update = (
        table: string,
        column: string,
        change: (current: ColumnTransformation, meta: ColumnMeta) => ColumnTransformation | null,
    ) =>
        set((state) => {
            const key = columnKey(table, column);
            const current = state.values[key];
            const meta = state.meta[key];
            const next = current && meta ? change(current, meta) : null;

            return next ? { values: { ...state.values, [key]: next } } : state;
        });

    return {
        ...empty,

        loadPayload: (payload) => {
            const meta: Record<ColumnKey, ColumnMeta> = {};
            const values: Record<ColumnKey, ColumnTransformation> = {};

            for (const table of payload.tables) {
                for (const column of table.columns) {
                    const key = columnKey(table.name, column.name);
                    const {
                        name,
                        type,
                        maxLength,
                        detectedMatcher,
                        options,
                        fakerCatalogKey,
                        suggestedFakerMethod,
                        references,
                        morphType,
                        ...transformation
                    } = column;

                    meta[key] = {
                        table: table.name,
                        name,
                        type,
                        maxLength,
                        detectedMatcher,
                        options,
                        fakerCatalogKey,
                        suggestedFakerMethod,
                        references,
                        morphType,
                    };
                    values[key] = transformation as ColumnTransformation;
                }
            }

            set({
                originalPayload: payload,
                fakerCatalogs: payload.fakerCatalogs,
                meta,
                initialValues: values,
                values,
            });
        },

        clear: () => set(empty),

        setStrategy: (table, column, strategy) =>
            update(table, column, (_, meta) =>
                meta.options.includes(strategy) ? defaultTransformationFor(strategy, meta) : null,
            ),

        applyFakerMethod: (table, column, method) =>
            update(table, column, () => ({
                strategy: 'fake',
                fakerMethod: method.fakerMethod,
                fakerArguments: [...method.fakerArguments],
            })),

        setFakerArgument: (table, column, index, value) =>
            update(table, column, (current) => {
                if (current.strategy !== 'fake') {
                    return null;
                }

                const fakerArguments = [...current.fakerArguments];

                fakerArguments[index] = value;

                return { ...current, fakerArguments };
            }),

        setField: (table, column, field, value) =>
            update(table, column, (current) => (field in current ? { ...current, [field]: value } : null)),

        resetAll: () => set((state) => ({ values: state.initialValues })),

        buildDraft: () => {
            const { originalPayload, meta, values } = get();
            const tables: CloningDraft['tables'] = {};

            if (originalPayload) {
                for (const key of Object.keys(values) as ColumnKey[]) {
                    const column = meta[key];

                    // A column kept as it is needs no rule.
                    if (column && values[key].strategy !== 'keep') {
                        tables[column.table] ??= {};
                        tables[column.table][column.name] = values[key];
                    }
                }
            }

            return { automatic: originalPayload !== null, locale: getLocale(), tables };
        },
    };
});
