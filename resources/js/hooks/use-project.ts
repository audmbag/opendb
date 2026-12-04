import { useHttp } from '@inertiajs/react';
import { useCallback, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { TablesSelectorFormRef } from '@/components/project/tables-selector';
import type { ConnectionTestResult } from '@/hooks/use-driver-config';
import { useDriverConfigTestConnection } from '@/hooks/use-driver-config';
import { translateErrors } from '@/lib/i18n';
import { useTempProjectStore } from '@/store/use-project-store';
import type { DriverConfig } from '@/types/databases';
import { DefaultDrivers } from '@/types/databases';
import type { Project } from '@/types/models/project';

export type ProjectInfo = Pick<Project, 'name' | 'path' | 'description' | 'id'>;

export type ProjectPartFromRef<T> = {
    submit: () => T;
};

export const isDirtyObject = function (oldValues: Record<string, any>, newValues: Record<string, any>): boolean {
    const oldKeys = Object.keys(oldValues);
    const newKeys = Object.keys(newValues);

    if (oldKeys.length !== newKeys.length) {
        return true;
    }

    return oldKeys.some((key) => oldValues[key] != newValues[key]);
};

type ProjectInfoProps = {
    defaults?: ProjectInfo;
    onStart?: () => void;
    onFinish?: () => void;
};

const useProjectInfo = ({ defaults, onFinish, onStart }: ProjectInfoProps) => {
    const tempProject = useTempProjectStore((d) => d.tmpProject);
    const setTempProject = useTempProjectStore((state) => state.fill);

    const { errors, post, data, setData, optimistic } = useHttp<ProjectInfo, Project>({
        id: defaults?.id || tempProject?.id || '',
        name: defaults?.name || tempProject?.name || '',
        path: defaults?.path || tempProject?.path || '',
        description: defaults?.description || tempProject?.description || '',
    });

    const submit = useCallback(async () => {
        optimistic(() => ({ id: tempProject?.id }));

        const oldData: ProjectInfo = {
            id: tempProject?.id || '',
            name: tempProject?.name || '',
            path: tempProject?.path || '',
            description: tempProject?.description || '',
        };

        if (tempProject?.id && !isDirtyObject(oldData, data)) {
            return Promise.resolve(tempProject);
        }

        const response = await post('/projects/store-infos', {
            onStart: onStart,
            onFinish: onFinish,
        });

        setTempProject(response);

        return response;
    }, [data, onFinish, onStart, optimistic, setTempProject, tempProject]);

    return {
        errors: translateErrors(errors),
        post,
        data,
        setData,
        optimistic,
        submit,
    };
};

export type ConnectionTestState = ConnectionTestResult & {
    triggered: boolean;
};

const CONNECTION_TEST_DEFAULT: ConnectionTestState = {
    success: false,
    triggered: false,
    message: '',
    willCreateDatabase: false,
};

const DRIVER_CONNECTION_DEFAULTS: Partial<Record<DefaultDrivers, { host: string; port: number; username: string }>> = {
    [DefaultDrivers.MYSQL]: { host: '127.0.0.1', port: 3306, username: 'root' },
    [DefaultDrivers.MARIADB]: { host: '127.0.0.1', port: 3306, username: 'root' },
    [DefaultDrivers.POSTGRESQL]: { host: '127.0.0.1', port: 5432, username: 'postgres' },
};

/**
 * Valeurs saisies dans le formulaire de configuration du driver.
 */
export type DriverConfigFormData = {
    driver_id: string;
    host: string;
    port: string;
    username: string;
    password: string;
    database: string;
};

/**
 * Données envoyées au serveur : seuls les champs affichés sont transmis.
 */
export type DriverConfigFormPayload = Pick<DriverConfigFormData, 'driver_id' | 'database'> &
    Partial<Pick<DriverConfigFormData, 'host' | 'port' | 'username' | 'password'>> & {
        id?: string;
    };

type ProjectDriverConfigProps = Pick<ProjectInfoProps, 'onStart' | 'onFinish'>;

const getConnectionDefaults = (
    driverId: string,
    defaults: Partial<DriverConfig>,
): Pick<DriverConfigFormData, 'host' | 'port' | 'username'> => {
    const driverDefaults = DRIVER_CONNECTION_DEFAULTS[driverId as DefaultDrivers];
    const saved = defaults.driver_id === driverId ? defaults : undefined;

    return {
        host: saved?.host || driverDefaults?.host || '',
        port: String(saved?.port || driverDefaults?.port || ''),
        username: saved?.username || driverDefaults?.username || '',
    };
};

const useProjectDriverConfig = ({ onStart, onFinish }: ProjectDriverConfigProps) => {
    const tempProject = useTempProjectStore((d) => d.tmpProject);

    const {
        testConnection,
        processing: processingTest,
        errors: testErrors,
        resetAndClearErrors,
    } = useDriverConfigTestConnection();

    const [testConnectionState, setTestConnectionState] = useState(CONNECTION_TEST_DEFAULT);

    const { post, optimistic, errors } = useHttp<DriverConfigFormPayload | null, { driverConfig: DriverConfig }>(null);

    const defaults = useMemo<Partial<DriverConfig>>(
        () => ({ ...tempProject?.driver_config }),
        [tempProject?.driver_config],
    );

    const [data, setFormData] = useState<DriverConfigFormData>(() => {
        const driverId = defaults.driver_id || DefaultDrivers.MYSQL;

        return {
            driver_id: driverId,
            ...getConnectionDefaults(driverId, defaults),
            password: defaults.password || '',
            database: defaults.database || '',
        };
    });

    const setData = useCallback((values: Partial<DriverConfigFormData>) => {
        setFormData((prev) => ({ ...prev, ...values }));
    }, []);

    const getData = useCallback((): DriverConfigFormPayload => {
        const payload: DriverConfigFormPayload = {
            driver_id: data.driver_id,
            database: data.database,
        };

        if (defaults.id) {
            payload.id = String(defaults.id);
        }

        if (data.driver_id !== DefaultDrivers.SQLITE) {
            payload.host = data.host;
            payload.port = data.port;
            payload.username = data.username;
            payload.password = data.password;
        }

        return payload;
    }, [data, defaults.id]);

    const submit = useCallback(async () => {
        const formData = getData();

        const oldData = {
            database: tempProject?.driver_config?.database,
            driver_id: tempProject?.driver_config?.driver_id,
            host: tempProject?.driver_config?.host,
            id: tempProject?.driver_config?.id,
            password: tempProject?.driver_config?.password,
            port: tempProject?.driver_config?.port,
            username: tempProject?.driver_config?.username,
        };

        if (tempProject?.driver_config?.id && !isDirtyObject(oldData, formData)) {
            return Promise.resolve({
                driverConfig: tempProject?.driver_config,
            });
        }

        optimistic(() => formData);

        return await post(`/projects/${tempProject?.id}/store-driver-config`, {
            onStart: onStart,
            onFinish: onFinish,
            onError: (errors) => {
                if (errors.connectionFailed) {
                    setTestConnectionState({
                        success: false,
                        triggered: true,
                        message: errors.connectionFailed,
                        willCreateDatabase: false,
                    });
                    toast.error(errors.connectionFailed);
                }
            },
        });
    }, [getData, onFinish, onStart, optimistic, post, tempProject?.driver_config, tempProject?.id]);

    const handleTestConnection = useCallback(async () => {
        setTestConnectionState(CONNECTION_TEST_DEFAULT);

        onStart?.();

        return await testConnection(
            getData() as unknown as DriverConfig,
            ({ success, message, willCreateDatabase }) => {
                setTestConnectionState({
                    success: success,
                    triggered: true,
                    message,
                    willCreateDatabase,
                });
                onFinish?.();
            },
            () => onFinish?.(),
        );
    }, [getData, onFinish, onStart, testConnection]);

    const resetData = useCallback(() => {
        resetAndClearErrors();
        setTestConnectionState(CONNECTION_TEST_DEFAULT);
    }, [resetAndClearErrors]);

    const changeDriver = useCallback(
        (driverId: string) => {
            setFormData((prev) => {
                const sqliteToggled =
                    (prev.driver_id === DefaultDrivers.SQLITE) !== (driverId === DefaultDrivers.SQLITE);

                return {
                    ...prev,
                    ...getConnectionDefaults(driverId, defaults),
                    driver_id: driverId,
                    database: sqliteToggled ? defaults.database || '' : prev.database,
                };
            });
            resetData();
        },
        [defaults, resetData],
    );

    return {
        errors: translateErrors({ ...testErrors, ...errors }),
        data,
        setData,
        getData,
        changeDriver,
        setTestConnectionState,
        testConnectionState,
        handleTestConnection,
        submit,
        processingTest,
        testErrors,
        resetData,
        defaults,
    };
};

type SaveProjectDataType = {
    agentDisabled: string[];
};

/**
 * The last step turns the draft into a project, with the tables its agent may not read.
 */
const useSaveProject = () => {
    const tempProject = useTempProjectStore((d) => d.tmpProject);
    const clearTempProject = useTempProjectStore((d) => d.clear);

    const tablesSelectorRef = useRef<TablesSelectorFormRef>(null);

    const { post, processing, optimistic } = useHttp<SaveProjectDataType, Project>({ agentDisabled: [] });

    const saveWithDisabledTables = useCallback(async () => {
        optimistic(() => ({ agentDisabled: tablesSelectorRef.current?.submit().agentDisabled ?? [] }));

        return await post(`/projects/${tempProject?.id}/save-table-infos`, {
            onSuccess: () => clearTempProject(),
        });
    }, [clearTempProject, optimistic, post, tempProject?.id]);

    return {
        processing,
        saveWithDisabledTables,
        tablesSelectorRef,
    };
};

export { useProjectInfo, useProjectDriverConfig, useSaveProject };
