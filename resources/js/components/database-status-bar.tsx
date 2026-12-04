import { useLaravelReactI18n } from 'laravel-react-i18n';
import {
    CheckIcon,
    ComputerIcon,
    CopyIcon,
    DatabaseIcon,
    EthernetPortIcon,
    GlobeIcon,
    LockKeyholeIcon,
    RefreshCwIcon,
    UserIcon,
} from 'lucide-react';
import React, { useCallback } from 'react';
import DatabaseIconHelper from '@/components/database-icon-helper';
import Button from '@/components/form/button';
import Tooltip from '@/components/tooltip';
import { H6, Muted, Small } from '@/components/typograpfy/typography';
import { Badge } from '@/components/ui/badge';
import { Separator } from '@/components/ui/separator';
import { useCopyConfig, useDriverConfigTestConnection } from '@/hooks/use-driver-config';
import { cn } from '@/lib/utils';
import { useDriverStore } from '@/store/driver-store';
import type { ConnectionLocation, DriverConfig } from '@/types/databases';

const DatabaseConnectionStatus = () => {
    const { t } = useLaravelReactI18n();

    return (
        <Tooltip value={t('projects.status.connected')}>
            <Badge
                variant="outline"
                className="bg-green-50 p-1.25 text-green-700 dark:bg-green-950 dark:text-green-300"
            >
                <span className="relative flex h-2 w-2">
                    <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-emerald-400 opacity-75"></span>
                    <span className="relative inline-flex h-2 w-2 rounded-full bg-emerald-500"></span>
                </span>
            </Badge>
        </Tooltip>
    );
};

const LOCATION_BADGES: Partial<Record<ConnectionLocation, { icon: typeof GlobeIcon; label: string; hint: string }>> = {
    remote: {
        icon: GlobeIcon,
        label: 'projects.status.location.remote',
        hint: 'projects.status.location.remote_hint',
    },
    ssh: {
        icon: LockKeyholeIcon,
        label: 'projects.status.location.ssh',
        hint: 'projects.status.location.ssh_hint',
    },
};

/**
 * Tells at a glance a database on another server or behind an SSH tunnel, where every query costs a round trip: a
 * database on this machine shows nothing.
 */
const DatabaseConnectionLocation = ({ location }: { location?: ConnectionLocation }) => {
    const { t } = useLaravelReactI18n();
    const badge = location && LOCATION_BADGES[location];

    if (!badge) {
        return null;
    }

    return (
        <Tooltip value={t(badge.hint)}>
            <Badge
                variant="outline"
                tabIndex={0}
                className="gap-1 text-muted-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
            >
                <badge.icon className="size-3" aria-hidden="true" />
                {t(badge.label)}
            </Badge>
        </Tooltip>
    );
};

type Props = {
    driver_config: DriverConfig;
    buttons?: ('reconnect' | 'copy')[];
    showLabels?: boolean;
} & React.ComponentProps<'div'>;

/**
 * A database at a glance: its system, where it is, its address, and buttons to test it again or copy its address. A
 * configuration not saved yet carries no driver: its name comes from the list of drivers.
 */
export function DatabaseStatusBar({
    driver_config,
    buttons = ['reconnect', 'copy'],
    showLabels = true,
    className,
}: Props) {
    const { t } = useLaravelReactI18n();
    const { processing, testConnection } = useDriverConfigTestConnection();
    const { copying, handleCopy } = useCopyConfig(driver_config, 5000);
    const drivers = useDriverStore((state) => state.drivers);
    const driver = driver_config.driver ?? drivers.find(({ id }) => id === driver_config.driver_id);

    const handleTestConnection = useCallback(async () => {
        await testConnection(driver_config);
    }, [driver_config, testConnection]);

    return (
        <div
            className={cn(
                'flex w-full animate-in flex-wrap items-center justify-between gap-4 overflow-hidden rounded-lg border-border bg-sidebar p-2 shadow-sm ring-1 ring-sidebar-border',
                className,
            )}
        >
            <div className="flex flex-1 flex-wrap items-center gap-4 overflow-hidden">
                <div className="flex items-center gap-2">
                    <DatabaseIconHelper
                        icon={driver?.icon}
                        forDriver={driver_config.driver_id}
                        fill
                        className="size-8"
                    />
                    <H6>{driver?.name ?? driver_config.driver_id?.toUpperCase()}</H6>
                </div>
                <DatabaseConnectionStatus />
                <DatabaseConnectionLocation location={driver_config.connection_location} />
                <div className="flex flex-1 scrollbar-none items-center gap-4 overflow-x-auto text-xs whitespace-nowrap">
                    <Separator orientation="vertical" />
                    {driver_config.driver_id !== 'sqlite' && (
                        <>
                            <div className="flex items-center gap-2">
                                <ComputerIcon className="size-4 text-muted-foreground" />
                                {showLabels && <Muted>{t('projects.status.host')}</Muted>}
                                <Small>{driver_config.host}</Small>
                            </div>
                            <div className="flex items-center gap-2">
                                <EthernetPortIcon className="size-4 text-muted-foreground" />
                                {showLabels && <Muted>{t('projects.status.port')}</Muted>}
                                <Small>{driver_config.port}</Small>
                            </div>
                            <div className="flex items-center gap-2">
                                <UserIcon className="size-4 text-muted-foreground" />
                                {showLabels && <Muted>{t('projects.status.username')}</Muted>}
                                <Small>{driver_config.username}</Small>
                            </div>
                        </>
                    )}
                    <div className="flex items-center gap-2">
                        <DatabaseIcon className="size-4 text-muted-foreground" />
                        {showLabels && <Muted>{t('projects.status.database')}</Muted>}
                        <Small>{driver_config.database}</Small>
                    </div>
                </div>
            </div>
            <div className="flex items-center gap-1">
                {buttons.includes('reconnect') && (
                    <Button
                        icon={RefreshCwIcon}
                        size="icon"
                        variant="secondary"
                        tooltip={t('projects.status.reconnect')}
                        onClick={handleTestConnection}
                        processing={processing}
                    />
                )}
                {buttons.includes('copy') && driver_config.connection_string && (
                    <Button
                        icon={copying ? CheckIcon : CopyIcon}
                        size="icon"
                        variant="secondary"
                        tooltip={
                            copying
                                ? t('projects.status.configuration_copied')
                                : t('projects.status.copy_configuration')
                        }
                        onClick={handleCopy}
                        stateAppearance={copying ? 'success' : undefined}
                    />
                )}
            </div>
        </div>
    );
}
