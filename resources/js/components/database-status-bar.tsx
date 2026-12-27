import { useLaravelReactI18n } from 'laravel-react-i18n';
import {
    CheckIcon,
    ComputerIcon,
    CopyIcon,
    DatabaseIcon,
    EthernetPortIcon,
    FolderIcon,
    FolderOpenIcon,
    GlobeIcon,
    LockKeyholeIcon,
    RefreshCwIcon,
    UnplugIcon,
    UserIcon,
} from 'lucide-react';
import React, { useCallback } from 'react';
import DatabaseIconHelper from '@/components/database-icon-helper';
import Button from '@/components/form/button';
import Tooltip from '@/components/tooltip';
import { H6, Muted, Small } from '@/components/typograpfy/typography';
import { Badge } from '@/components/ui/badge';
import { Separator } from '@/components/ui/separator';
import { useCopyConfig, useDriverConfigTestConnection, useSavedConnectionTest } from '@/hooks/use-driver-config';
import { useOpenProjectFolder } from '@/hooks/use-project';
import { cn } from '@/lib/utils';
import { useDriverStore } from '@/store/driver-store';
import type { ConnectionLocation, DriverConfig } from '@/types/databases';
import type { Project } from '@/types/models/project';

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

/**
 * A path that gives up its folders first when it lacks room: the name at its end is what tells it from another.
 */
const Path = ({ path }: { path: string }) => {
    const end = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));

    return (
        <Small className="flex min-w-0 leading-normal" title={path}>
            {end > 0 && <span className="truncate">{path.slice(0, end)}</span>}
            <span className="max-w-full shrink-0 truncate">{end > 0 ? path.slice(end) : path}</span>
        </Small>
    );
};

type Props = {
    driver_config: DriverConfig;
    /** The folder of the project, shown and opened from the bar. */
    path?: string;
    /** The project whose saved connection the bar shows: the server tests it again with its own secrets. */
    projectId?: Project['id'];
    buttons?: ('open-folder' | 'reconnect' | 'copy' | 'disconnect')[];
    /** Shown before the buttons, like the read-only mode of the project. */
    actions?: React.ReactNode;
    showLabels?: boolean;
    /**
     * Leaves the project: without it, the bar has no disconnect button.
     */
    onDisconnect?: () => void;
    disconnecting?: boolean;
} & React.ComponentProps<'div'>;

/**
 * A database at a glance: its system, where it is, its address, and buttons to test it again or copy its address. A
 * configuration not saved yet carries no driver: its name comes from the list of drivers.
 */
export function DatabaseStatusBar({
    driver_config,
    path,
    projectId,
    buttons = ['reconnect', 'copy'],
    actions,
    showLabels = true,
    onDisconnect,
    disconnecting = false,
    className,
}: Props) {
    const { t } = useLaravelReactI18n();
    const { processing: testingForm, testConnection } = useDriverConfigTestConnection();
    const { processing: testingSaved, testSavedConnection } = useSavedConnectionTest(projectId);
    const { copying, handleCopy } = useCopyConfig(driver_config, 5000);
    const { openFolder, processing: openingFolder } = useOpenProjectFolder(projectId);
    const drivers = useDriverStore((state) => state.drivers);
    const driver = driver_config.driver ?? drivers.find(({ id }) => id === driver_config.driver_id);

    const handleTestConnection = useCallback(async () => {
        if (projectId) {
            await testSavedConnection();

            return;
        }

        await testConnection(driver_config);
    }, [driver_config, projectId, testConnection, testSavedConnection]);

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
                    {path && (
                        <>
                            <Separator orientation="vertical" />
                            <div className="flex min-w-0 items-center gap-2">
                                <FolderIcon className="size-4 shrink-0 text-muted-foreground" />
                                <Path path={path} />
                            </div>
                        </>
                    )}
                    <Separator orientation="vertical" />
                    {/* Without the address, kept from who does not manage the project, only the database is shown. */}
                    {driver_config.driver_id !== 'sqlite' && driver_config.host != null && (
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
                    <div className="flex min-w-0 items-center gap-2">
                        <DatabaseIcon className="size-4 shrink-0 text-muted-foreground" />
                        {showLabels && <Muted>{t('projects.status.database')}</Muted>}
                        <Path path={driver_config.database ?? ''} />
                    </div>
                </div>
            </div>
            <div className="flex items-center gap-1">
                {actions}
                {buttons.includes('open-folder') && path && projectId && (
                    <Button
                        icon={FolderOpenIcon}
                        size="icon"
                        variant="secondary"
                        tooltip={t('projects.status.open_folder')}
                        onClick={openFolder}
                        processing={openingFolder}
                    />
                )}
                {buttons.includes('reconnect') && (
                    <Button
                        icon={RefreshCwIcon}
                        size="icon"
                        variant="secondary"
                        tooltip={t('projects.status.reconnect')}
                        onClick={handleTestConnection}
                        processing={testingForm || testingSaved}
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
                {buttons.includes('disconnect') && onDisconnect && (
                    <Button
                        icon={UnplugIcon}
                        size="icon"
                        variant="destructive"
                        tooltip={t('projects.status.disconnect')}
                        onClick={onDisconnect}
                        processing={disconnecting}
                    />
                )}
            </div>
        </div>
    );
}
