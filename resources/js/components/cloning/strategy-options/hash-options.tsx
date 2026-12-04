import { useLaravelReactI18n } from 'laravel-react-i18n';
import React from 'react';
import { columnKey, useCloningStore } from '@/components/cloning/cloning-store';
import type { StrategyOptionsProps } from '@/components/cloning/strategy-options/types';
import Select from '@/components/form/select';

/** The hashes opendb computes, with the length of their hexadecimal digest. */
const HASH_ALGORITHMS = [
    { value: 'sha256', label: 'SHA-256', length: 64 },
    { value: 'sha512', label: 'SHA-512', length: 128 },
    { value: 'md5', label: 'MD5', length: 32 },
    { value: 'sha1', label: 'SHA-1', length: 40 },
];

const HashOptions = ({ table, column, transformation }: StrategyOptionsProps) => {
    const { t } = useLaravelReactI18n();
    const setField = useCloningStore((s) => s.setField);
    const maxLength = useCloningStore((s) => s.meta[columnKey(table, column)]?.maxLength ?? null);

    if (transformation.strategy !== 'hash') {
        return null;
    }

    // A digest longer than the column wouldn't fit in it.
    const algorithms = HASH_ALGORITHMS.filter(({ length }) => maxLength === null || length <= maxLength).map(
        ({ value, label }) => ({ value, label }),
    );

    return (
        <Select
            label={t('cloning.ui.hash_algorithm')}
            value={transformation.algorithm}
            onValueChange={(value) => setField(table, column, 'algorithm', value)}
            items={algorithms}
        />
    );
};

export default HashOptions;
