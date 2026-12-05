import { useLaravelReactI18n } from 'laravel-react-i18n';
import { ComputerIcon, DatabaseIcon, EthernetPortIcon, UserIcon, UserKeyIcon } from 'lucide-react';
import React, { useImperativeHandle } from 'react';
import type { CloningDriverConfig } from '@/components/cloning/cloning.types';
import Collapsible from '@/components/collapsible';
import Input from '@/components/form/input';
import InputFile from '@/components/form/input-file';
import Switch from '@/components/form/switch';
import DatabaseDriverSelector from '@/components/project/database-driver-selector';
import SSHConfigForm from '@/components/project/ssh-config-form';
import TestConnectionButton from '@/components/project/test-connection-button';
import type { ConnectionTestResult } from '@/hooks/use-driver-config';
import type { ProjectPartFromRef } from '@/hooks/use-project';
import { useProjectDriverConfig } from '@/hooks/use-project';
import type { DriverConfig } from '@/types/databases';
import { DefaultDrivers } from '@/types/databases';
import type { Project } from '@/types/models/project';

export type DriverConfigFormProps = ProjectPartFromRef<
    Promise<{ driverConfig?: DriverConfig; message?: string } | undefined>
> & {
    testConnection: () => Promise<ConnectionTestResult | undefined>;
    getCloningData: () => CloningDriverConfig;
};

type Props = {
    ref?: React.Ref<DriverConfigFormProps>;
    onStart?: () => void;
    onFinish?: () => void;
    /** The target of a cloning: no SSH tunnel, and a database that may be created. */
    cloning?: boolean;
    /** The project whose saved connection the form changes, from its settings. */
    savedProject?: Pick<Project, 'id' | 'driver_config'>;
};

/**
 * The connection of a project, through an SSH tunnel when the database is only reachable from its server; or the
 * database a project's database is cloned into.
 */
const DriverConfigForm = ({ ref, onStart, onFinish, cloning = false, savedProject }: Props) => {
    const { t } = useLaravelReactI18n();
    const {
        data,
        setData,
        setSshData,
        getCloningData,
        changeDriver,
        testConnectionState,
        handleTestConnection,
        submit,
        processingTest,
        errors,
        keptSecrets,
    } = useProjectDriverConfig({ onStart, onFinish, cloning, savedProject });

    useImperativeHandle(ref, () => ({
        submit,
        testConnection: handleTestConnection,
        getCloningData,
    }));

    return (
        <div className="flex flex-col gap-4">
            <DatabaseDriverSelector selectedDriver={data.driver_id} onDriverChange={(e) => changeDriver(e.id)} />
            {data.driver_id !== DefaultDrivers.SQLITE && (
                <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                    <div className="col-span-1 flex flex-col gap-4 sm:col-span-2 sm:flex-row">
                        <Input
                            label={t('projects.form.host')}
                            placeholder={t('projects.form.host_placeholder')}
                            className="flex-2"
                            name="host"
                            error={errors?.host}
                            value={data.host}
                            onChange={(e) => setData({ host: e.target.value })}
                            icon={ComputerIcon}
                        />
                        <Input
                            label={t('projects.form.port')}
                            placeholder={t('projects.form.port_placeholder')}
                            className="flex-1"
                            name="port"
                            type="number"
                            value={data.port}
                            onChange={(e) => setData({ port: e.target.value })}
                            error={errors?.port}
                            icon={EthernetPortIcon}
                        />
                    </div>
                    <Input
                        label={t('projects.form.username')}
                        placeholder={t('projects.form.username_placeholder')}
                        name="username"
                        value={data.username}
                        onChange={(e) => setData({ username: e.target.value })}
                        error={errors?.username}
                        icon={UserIcon}
                    />
                    <Input
                        label={t('projects.form.password')}
                        placeholder={
                            keptSecrets
                                ? t(`projects.form.password_kept_${keptSecrets}`)
                                : t('projects.form.password_placeholder')
                        }
                        type="password"
                        name="password"
                        value={data.password}
                        onChange={(e) => setData({ password: e.target.value })}
                        error={errors?.password}
                        icon={UserKeyIcon}
                    />
                    <div className="flex items-end gap-2 sm:col-span-2">
                        <Input
                            label={t('projects.form.database')}
                            placeholder={t('projects.form.database_placeholder')}
                            className="flex-1"
                            name="database"
                            value={data.database}
                            onChange={(e) => setData({ database: e.target.value })}
                            error={errors?.database}
                            icon={DatabaseIcon}
                        />
                    </div>
                    {!cloning && (
                        <div className="sm:col-span-2">
                            <Collapsible
                                label={t('projects.form.use_ssh')}
                                open={data.sshOpen}
                                onOpenChange={(sshOpen) => setData({ sshOpen })}
                                className="rounded-md pt-2.5 data-[state=open]:bg-muted"
                            >
                                <SSHConfigForm
                                    data={data.ssh}
                                    onChange={setSshData}
                                    errors={errors}
                                    keepsSavedSecrets={keptSecrets === 'saved'}
                                />
                            </Collapsible>
                        </div>
                    )}
                </div>
            )}

            {data.driver_id === DefaultDrivers.SQLITE && (
                <div>
                    <InputFile
                        name="database"
                        error={errors?.database}
                        targetFileExtensions={['sqlite', 'db']}
                        value={data.database}
                        onChange={(database) => setData({ database })}
                        icon={DatabaseIcon}
                    />
                </div>
            )}

            {cloning && (
                <Switch
                    label={t('projects.form.create_database')}
                    name="create_database_if_not_exists"
                    orientation="horizontal"
                    checked={data.create_database_if_not_exists}
                    onCheckedChange={(checked) => setData({ create_database_if_not_exists: checked })}
                />
            )}

            <TestConnectionButton
                state={testConnectionState}
                processing={processingTest}
                onTrigger={handleTestConnection}
            />
        </div>
    );
};

export default DriverConfigForm;
