import { useHttp } from '@inertiajs/react';
import { useCallback } from 'react';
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
};

const purgeConfig = (driverConfig: DriverConfig): Omit<DriverConfig, 'id'> & { id?: number } => {
    if (driverConfig.driver_id === DefaultDrivers.SQLITE) {
        return {
            database: driverConfig.database,
            driver_id: driverConfig.driver_id,
            id: driverConfig.id,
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

export { useDriverConfigTestConnection, useDriverConfig };
