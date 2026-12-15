import { useHttp } from '@inertiajs/react';
import { useCallback, useRef, useState } from 'react';
import { toast } from 'sonner';
import { trans } from '@/lib/i18n';
import { useDriverStore } from '@/store/driver-store';
import type { Driver, DriverConfig } from '@/types/databases';
import { DefaultDrivers } from '@/types/databases';
import type { APIData } from '@/types/global';

/**
 * The answer of a connection test. The server sends a translation key with the address when the database answers, and
 * the driver's own error otherwise: `message` is translated here, once.
 */
export type ConnectionTestResult = {
    success: boolean;
    message: string;
    connection?: string;
    willCreateDatabase?: boolean;
    /** The fingerprint of an SSH server met for the first time, for the user to trust it or not. */
    hostKey?: string;
    /** The server that key belongs to: the SSH server, or one of the jump hosts on the way to it. */
    hostKeyServer?: string;
};

const purgeConfig = (driverConfig: DriverConfig): Omit<DriverConfig, 'id'> & { id?: number } => {
    if (driverConfig.driver_id === DefaultDrivers.SQLITE) {
        return {
            database: driverConfig.database,
            driver_id: driverConfig.driver_id,
            id: driverConfig.id,
            create_database_if_not_exists: driverConfig.create_database_if_not_exists,
            from_id: driverConfig.from_id,
        };
    }

    return {
        driver_id: driverConfig.driver_id,
        host: driverConfig.host,
        port: driverConfig.port,
        username: driverConfig.username,
        password: driverConfig.password,
        database: driverConfig.database,
        ssh: driverConfig.ssh,
        id: driverConfig.id,
        create_database_if_not_exists: driverConfig.create_database_if_not_exists,
        from_id: driverConfig.from_id,
    };
};

const useDriverConfig = () => {
    const loadDriversRequest = useHttp<object, APIData<Driver>>({});

    const drivers = useDriverStore((state) => state.drivers);
    const fillDrivers = useDriverStore((state) => state.fillDrivers);

    const loadDrivers = useCallback(
        (refresh: boolean = false) => {
            if (drivers.length > 0 && !refresh) {
                return;
            }

            void loadDriversRequest.get('/helpers/database-ms', {
                onSuccess: ({ data }) => {
                    fillDrivers(data);
                },
                onError: () => {
                    toast.error(trans('projects.drivers_load_failed'), {
                        id: 'load-database-ms-error',
                    });
                },
            });
        },
        [drivers.length, fillDrivers],
    );

    return {
        loadDrivers,
        loadDriversRequest,
        drivers,
    };
};

const useDriverConfigTestConnection = () => {
    const { post, errors, processing, resetAndClearErrors, optimistic } = useHttp<
        Omit<DriverConfig, 'id'>,
        ConnectionTestResult
    >();

    const testConnection = useCallback(
        async (
            driverConfig: DriverConfig,
            successCallback?: (result: ConnectionTestResult) => void,
            errorCallback?: () => void,
        ) => {
            resetAndClearErrors();

            optimistic(() => purgeConfig(driverConfig));

            return await post('/helpers/test-connection', {
                onSuccess: (answer) => {
                    const result = {
                        ...answer,
                        message: trans(answer.message, { connection: answer.connection ?? '' }),
                    };

                    successCallback?.(result);

                    // A server met for the first time asks the user first, rather than failing.
                    if (!result.hostKey) {
                        toast[result.success ? 'success' : 'error'](result.message);
                    }
                },
                onError: (errors) => {
                    if (errors.unexpectedError) {
                        toast.error(errors.unexpectedError);
                    }

                    errorCallback?.();
                },
                onHttpException: () => errorCallback?.(),
            });
        },
        [optimistic, resetAndClearErrors],
    );

    return {
        processing,
        errors,
        testConnection,
        resetAndClearErrors,
    };
};

/**
 * Reach the saved database of a project again, tested by the server with its own secrets: the page never holds them.
 */
const useSavedConnectionTest = (projectId?: string) => {
    const { post, processing } = useHttp<object, ConnectionTestResult>({});

    const testSavedConnection = useCallback(async () => {
        if (!projectId) {
            return;
        }

        await post(`/projects/${projectId}/test-connection`, {
            onSuccess: (answer) => {
                const message = trans(answer.message, { connection: answer.connection ?? '' });

                toast[answer.success ? 'success' : 'error'](message);
            },
            onHttpException: () => {
                toast.error(trans('common.unexpected_error'));

                return false;
            },
        }).catch(() => null);
    }, [post, projectId]);

    return { processing, testSavedConnection };
};

/**
 * Copies the address of the connection, its password masked; `copying` stays true for `duration` milliseconds.
 */
const useCopyConfig = (driverConfig: Pick<DriverConfig, 'connection_string'>, duration: number = 1000) => {
    const [copying, setCopying] = useState(false);
    const timeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);

    const handleCopy = useCallback(() => {
        if (!driverConfig.connection_string) {
            return;
        }

        setCopying(true);

        if (timeoutRef.current) {
            clearTimeout(timeoutRef.current);
        }

        void navigator.clipboard.writeText(String(driverConfig.connection_string)).then(() => {
            toast.success(
                trans('projects.configuration_copied', { configuration: String(driverConfig.connection_string) }),
            );
        });

        timeoutRef.current = setTimeout(() => setCopying(false), duration);
    }, [driverConfig.connection_string, duration]);

    return { copying, handleCopy };
};

export { useDriverConfigTestConnection, useSavedConnectionTest, useCopyConfig, useDriverConfig };
