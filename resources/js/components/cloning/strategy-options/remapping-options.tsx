import { useLaravelReactI18n } from 'laravel-react-i18n';
import React, { useMemo } from 'react';
import { useCloningStore } from '@/components/cloning/cloning-store';
import type { StrategyOptionsProps } from '@/components/cloning/strategy-options/types';
import { Muted } from '@/components/typograpfy/typography';

/**
 * What the remapping of a primary key does, and the foreign keys that follow it.
 */
const RemappingOptions = ({ table, column }: StrategyOptionsProps) => {
    const { t } = useLaravelReactI18n();
    const meta = useCloningStore((s) => s.meta);

    const followers = useMemo(
        () =>
            Object.values(meta)
                .filter(({ references }) => references?.table === table && references.column === column)
                .map(({ table: followerTable, name }) => `${followerTable}.${name}`),
        [meta, table, column],
    );

    return (
        <div className="flex flex-col justify-center gap-1">
            <Muted className="text-xs">{t('cloning.ui.remapping.description')}</Muted>
            {followers.length > 0 && (
                <Muted className="text-xs wrap-anywhere">
                    {t('cloning.ui.remapping.followers', { columns: followers.join(', ') })}
                </Muted>
            )}
        </div>
    );
};

export default RemappingOptions;
