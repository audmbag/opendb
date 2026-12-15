import { useHttp } from '@inertiajs/react';
import { ShieldQuestionIcon } from 'lucide-react';
import { useCallback, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import AlertDialog from '@/components/alert-dialog';
import type { CloningDriverConfig } from '@/components/cloning/cloning.types';
import type { TablesSelectorFormRef } from '@/components/project/tables-selector';
import type { ConnectionTestResult } from '@/hooks/use-driver-config';
import { useDriverConfigTestConnection } from '@/hooks/use-driver-config';
import { trans, translateErrors, translateMessage } from '@/lib/i18n';
import { useTempProjectStore } from '@/store/use-project-store';
import type { DriverConfig, SSHAuth, SSHConfiguration } from '@/types/databases';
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
    sshOpen: boolean;
    ssh: SSHConfigFormData;
    /** The target of a cloning may be a database to create. */
    create_database_if_not_exists: boolean;
};

/**
 * Valeurs saisies pour le tunnel SSH.
 */
export type SSHConfigFormData = {
    host: string;
    port: string;
    user: string;
    auth: SSHAuth;
    id_file: string;
    passphrase: string;
    password: string;
};

/**
 * Données envoyées au serveur : seuls les champs affichés sont transmis.
 */
export type DriverConfigFormPayload = Pick<DriverConfigFormData, 'driver_id' | 'database'> &
    Partial<Pick<DriverConfigFormData, 'host' | 'port' | 'username' | 'password'>> & {
        id?: string;
        ssh?: SSHConfiguration;
        create_database_if_not_exists?: boolean;
        /** The project whose saved secrets fill those left empty, on the same server. */
        from_id?: string;
    };

/**
 * A secret left empty that the server may take from a saved connection: that of the project, or that of the source of
 * a cloning.
 */
export type KeptSecrets = 'saved' | 'source';

const SSH_DEFAULTS: SSHConfigFormData = {
    host: '',
    port: '',
    user: '',
    auth: 'key',
    id_file: '',
    passphrase: '',
    password: '',
};

const toSshFormData = (ssh?: SSHConfiguration | null): SSHConfigFormData => ({
    host: ssh?.host ?? '',
    port: ssh?.port ? String(ssh.port) : '',
    user: ssh?.user ?? '',
    auth: ssh?.auth ?? 'key',
    id_file: ssh?.id_file ?? '',
    passphrase: ssh?.passphrase ?? '',
    password: ssh?.password ?? '',
});

/**
 * Le tunnel tel qu'il est envoyé : seuls les secrets de la façon de se connecter choisie, et le port s'il est donné.
 */
const toSshPayload = (ssh: SSHConfigFormData): SSHConfiguration => ({
    host: ssh.host,
    user: ssh.user,
    auth: ssh.auth,
    ...(ssh.port.trim() ? { port: ssh.port.trim() } : {}),
    ...(ssh.auth === 'key' ? { id_file: ssh.id_file, passphrase: ssh.passphrase || undefined } : {}),
    ...(ssh.auth === 'password' ? { password: ssh.password } : {}),
});

/**
 * Asks the user whether to trust an SSH server met for the first time, by the fingerprint of its key. Through jump
 * hosts, each server met for the first time is asked for in turn.
 */
const trustHostKey = (fingerprint: string, server = '') =>
    AlertDialog.call({
        title: trans('projects.form.ssh_trust_title'),
        description: trans('projects.form.ssh_trust_description', { fingerprint, server }),
        confirmText: trans('projects.form.ssh_trust'),
        icon: ShieldQuestionIcon,
    });

const withTrustedKey = (payload: DriverConfigFormPayload, trustedKey?: string): DriverConfigFormPayload =>
    trustedKey && payload.ssh ? { ...payload, ssh: { ...payload.ssh, trusted_key: trustedKey } } : payload;

type ProjectDriverConfigProps = Pick<ProjectInfoProps, 'onStart' | 'onFinish'> & {
    /** The form of the target of a cloning: no SSH tunnel, and a database that may be created. */
    cloning?: boolean;
    /** The project whose saved connection the form changes, from its settings: the page has none of its secrets. */
    savedProject?: Pick<Project, 'id' | 'driver_config'>;
};

/**
 * The database proposed to clone `database` into: a « -clone » file next to a SQLite database, a name ending in
 * « _clone » on a server.
 */
const cloneDatabaseName = (database: string, driverId: string): string => {
    if (database === '') {
        return '';
    }

    if (driverId === DefaultDrivers.SQLITE) {
        return /\.[^./\\]+$/.test(database) ? database.replace(/(\.[^./\\]+)$/, '-clone$1') : `${database}-clone`;
    }

    return `${database}_clone`;
};

/**
 * The database the form offers for a driver: that of the defaults when both are SQLite or both a server, as a file
 * and a name don't fit each other. A cloning offers a server the name of the proposed file.
 */
const defaultDatabase = (driverId: string, defaults: Partial<DriverConfig>, cloning: boolean): string => {
    const isSqlite = (id?: string) => id === DefaultDrivers.SQLITE;

    if (isSqlite(driverId) === isSqlite(defaults.driver_id)) {
        return defaults.database || '';
    }

    if (!cloning || isSqlite(driverId)) {
        return '';
    }

    const file = (defaults.database ?? '').split(/[/\\]/).pop() ?? '';

    return file.replace(/\.[^.]+$/, '').replace(/[^A-Za-z0-9_]+/g, '_');
};

/**
 * A tunnel as a string, to tell whether the saved one changed: the port may come back as a number.
 */
const sshKey = (ssh?: SSHConfiguration | null) => (ssh ? JSON.stringify(toSshPayload(toSshFormData(ssh))) : '');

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

const useProjectDriverConfig = ({ onStart, onFinish, cloning = false, savedProject }: ProjectDriverConfigProps) => {
    const tempProject = useTempProjectStore((d) => d.tmpProject);
    const cloningDriverConfig = useTempProjectStore((d) => d.cloningDriverConfig);

    const {
        testConnection,
        processing: processingTest,
        errors: testErrors,
        resetAndClearErrors,
    } = useDriverConfigTestConnection();

    const [testConnectionState, setTestConnectionState] = useState(CONNECTION_TEST_DEFAULT);

    const { post, put, optimistic, errors } = useHttp<
        DriverConfigFormPayload | null,
        { driverConfig: DriverConfig } | { message: string }
    >(null);

    // The target of a cloning keeps what the user typed in it; at first, a new database next to the source.
    const defaults = useMemo<Partial<DriverConfig>>(() => {
        const source = tempProject?.driver_config;

        if (savedProject) {
            return { ...savedProject.driver_config };
        }

        if (!cloning) {
            return { ...source };
        }

        if (cloningDriverConfig) {
            return { ...cloningDriverConfig } as Partial<DriverConfig>;
        }

        return {
            ...source,
            id: undefined,
            ssh: undefined,
            database: cloneDatabaseName(source?.database ?? '', source?.driver_id ?? ''),
            create_database_if_not_exists: true,
        };
    }, [cloning, cloningDriverConfig, savedProject, tempProject?.driver_config]);

    // The secrets the server keeps when left empty: the page of a project, and a cloning from it, never holds them.
    const fromId = savedProject?.id ?? (cloning ? tempProject?.id : undefined);
    const keptSecrets: KeptSecrets | undefined = savedProject
        ? 'saved'
        : cloning && tempProject?.driver_config && !tempProject.driver_config.password
          ? 'source'
          : undefined;

    const [data, setFormData] = useState<DriverConfigFormData>(() => {
        const driverId = defaults.driver_id || DefaultDrivers.MYSQL;

        return {
            driver_id: driverId,
            ...getConnectionDefaults(driverId, defaults),
            password: defaults.password || '',
            database: defaults.database || '',
            sshOpen: !!defaults.ssh,
            ssh: defaults.ssh ? toSshFormData(defaults.ssh) : SSH_DEFAULTS,
            create_database_if_not_exists: !!defaults.create_database_if_not_exists,
        };
    });

    const setData = useCallback((values: Partial<DriverConfigFormData>) => {
        setFormData((prev) => ({ ...prev, ...values }));
    }, []);

    const setSshData = useCallback((values: Partial<SSHConfigFormData>) => {
        setFormData((prev) => ({ ...prev, ssh: { ...prev.ssh, ...values } }));
    }, []);

    const getData = useCallback((): DriverConfigFormPayload => {
        const payload: DriverConfigFormPayload = {
            driver_id: data.driver_id,
            database: data.database,
        };

        if (defaults.id && !cloning && !savedProject) {
            payload.id = String(defaults.id);
        }

        if (fromId) {
            payload.from_id = fromId;
        }

        if (data.driver_id !== DefaultDrivers.SQLITE) {
            payload.host = data.host;
            payload.port = data.port;
            payload.username = data.username;
            payload.password = data.password;

            if (data.sshOpen && !cloning) {
                payload.ssh = toSshPayload(data.ssh);
            }
        }

        if (cloning && data.create_database_if_not_exists) {
            payload.create_database_if_not_exists = true;
        }

        return payload;
    }, [cloning, data, defaults.id, fromId, savedProject]);

    const getCloningData = useCallback((): CloningDriverConfig => {
        const { id: _id, ssh: _ssh, ...payload } = getData();

        return payload;
    }, [getData]);

    const submit = useCallback(async () => {
        const formData = getData();

        // The settings of a project save its connection in its place, once its database answers.
        if (savedProject) {
            const send = async (trustedKey?: string): Promise<{ message: string } | undefined> => {
                let hostKey: string | undefined;
                let hostKeyServer: string | undefined;

                optimistic(() => withTrustedKey(formData, trustedKey));

                const response = await put(`/projects/${savedProject.id}/settings/database`, {
                    onStart: onStart,
                    onFinish: onFinish,
                    onError: (errors) => {
                        if (errors.hostKey) {
                            hostKey = errors.hostKey;
                            hostKeyServer = errors.hostKeyServer;
                        } else if (errors.connectionFailed) {
                            setTestConnectionState({
                                success: false,
                                triggered: true,
                                message: errors.connectionFailed,
                                willCreateDatabase: false,
                            });
                            toast.error(errors.connectionFailed);
                        }
                    },
                }).catch(() => undefined);

                if (hostKey && hostKey !== trustedKey && (await trustHostKey(hostKey, hostKeyServer))) {
                    return send(hostKey);
                }

                return response as { message: string } | undefined;
            };

            return send();
        }

        const oldData = {
            database: tempProject?.driver_config?.database,
            driver_id: tempProject?.driver_config?.driver_id,
            host: tempProject?.driver_config?.host,
            id: tempProject?.driver_config?.id,
            password: tempProject?.driver_config?.password,
            port: tempProject?.driver_config?.port,
            username: tempProject?.driver_config?.username,
            ssh: sshKey(tempProject?.driver_config?.ssh),
        };

        if (tempProject?.driver_config?.id && !isDirtyObject(oldData, { ...formData, ssh: sshKey(formData.ssh) })) {
            return Promise.resolve({
                driverConfig: tempProject?.driver_config,
            });
        }

        const send = async (trustedKey?: string): Promise<{ driverConfig: DriverConfig } | undefined> => {
            let hostKey: string | undefined;
            let hostKeyServer: string | undefined;

            optimistic(() => withTrustedKey(formData, trustedKey));

            const response = await post(`/projects/${tempProject?.id}/store-driver-config`, {
                onStart: onStart,
                onFinish: onFinish,
                onError: (errors) => {
                    if (errors.hostKey) {
                        hostKey = errors.hostKey;
                        hostKeyServer = errors.hostKeyServer;
                    } else if (errors.connectionFailed) {
                        setTestConnectionState({
                            success: false,
                            triggered: true,
                            message: errors.connectionFailed,
                            willCreateDatabase: false,
                        });
                        toast.error(errors.connectionFailed);
                    }
                },
            }).catch(() => undefined);

            if (hostKey && hostKey !== trustedKey && (await trustHostKey(hostKey, hostKeyServer))) {
                return send(hostKey);
            }

            return response as { driverConfig: DriverConfig } | undefined;
        };

        return send();
    }, [getData, onFinish, onStart, optimistic, post, put, savedProject, tempProject?.driver_config, tempProject?.id]);

    const handleTestConnection = useCallback(async () => {
        const run = async (trustedKey?: string): Promise<ConnectionTestResult | undefined> => {
            setTestConnectionState(CONNECTION_TEST_DEFAULT);
            onStart?.();

            const result = await testConnection(
                withTrustedKey(getData(), trustedKey) as unknown as DriverConfig,
                ({ success, message, willCreateDatabase, hostKey }) => {
                    if (!hostKey) {
                        setTestConnectionState({
                            success: success,
                            triggered: true,
                            message,
                            willCreateDatabase,
                        });
                    }

                    onFinish?.();
                },
                () => onFinish?.(),
            );

            if (
                result?.hostKey &&
                result.hostKey !== trustedKey &&
                (await trustHostKey(result.hostKey, result.hostKeyServer))
            ) {
                return run(result.hostKey);
            }

            return result;
        };

        return run();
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
                    database: sqliteToggled ? defaultDatabase(driverId, defaults, cloning) : prev.database,
                };
            });
            resetData();
        },
        [cloning, defaults, resetData],
    );

    return {
        errors: translateErrors({ ...testErrors, ...errors }),
        data,
        setData,
        setSshData,
        getData,
        getCloningData,
        changeDriver,
        setTestConnectionState,
        testConnectionState,
        handleTestConnection,
        submit,
        processingTest,
        testErrors,
        resetData,
        defaults,
        keptSecrets,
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

/**
 * Open the folder of the project in the file explorer of the system. A failure says why: the folder is missing, or
 * the explorer refused it.
 */
const useOpenProjectFolder = (projectId?: Project['id']) => {
    const { post, processing } = useHttp<object, null>({});

    const openFolder = useCallback(() => {
        if (!projectId) {
            return;
        }

        post(`/projects/${projectId}/open-folder`, {
            onError: (errors: Record<string, string>) => {
                toast.error(trans('projects.open_folder_failed'), {
                    id: 'open-project-folder-error',
                    description: errors.folder ? translateMessage(trans, errors.folder) : undefined,
                });
            },
            onHttpException: () => {
                toast.error(trans('projects.open_folder_failed'), { id: 'open-project-folder-error' });

                return false;
            },
        }).catch(() => null);
    }, [post, projectId]);

    return { openFolder, processing };
};

export { useProjectInfo, useProjectDriverConfig, useSaveProject, useOpenProjectFolder };
