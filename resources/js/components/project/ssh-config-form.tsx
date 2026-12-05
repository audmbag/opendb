import { useLaravelReactI18n } from 'laravel-react-i18n';
import type { LucideIcon } from 'lucide-react';
import {
    ComputerIcon,
    EthernetPortIcon,
    FileKeyIcon,
    KeyRoundIcon,
    LockKeyholeIcon,
    UserIcon,
    UserKeyIcon,
    WalletCardsIcon,
} from 'lucide-react';
import Input from '@/components/form/input';
import InputFile from '@/components/form/input-file';
import { Muted } from '@/components/typograpfy/typography';
import { Field, FieldLabel, FieldLegend, FieldSet, FieldTitle } from '@/components/ui/field';
import { RadioGroup, RadioGroupItem } from '@/components/ui/radio-group';
import type { SSHConfigFormData } from '@/hooks/use-project';
import type { SSHAuth } from '@/types/databases';

type Props = {
    errors?: Record<string, string | undefined>;
    data: SSHConfigFormData;
    onChange: (values: Partial<SSHConfigFormData>) => void;
    /** A saved tunnel: its passphrase and password, left empty, stay those saved while the server is the same. */
    keepsSavedSecrets?: boolean;
};

const AUTH_METHODS: { id: SSHAuth; icon: LucideIcon }[] = [
    { id: 'key', icon: FileKeyIcon },
    { id: 'agent', icon: WalletCardsIcon },
    { id: 'password', icon: LockKeyholeIcon },
];

/**
 * The SSH server in front of the database, and how to sign in to it: a key file with its passphrase if it has one, the
 * keys of the user's SSH agent, or a password.
 */
const SSHConfigForm = ({ data, onChange, errors, keepsSavedSecrets = false }: Props) => {
    const { t } = useLaravelReactI18n();

    return (
        <div className="grid grid-cols-1 gap-4 rounded-lg bg-background p-4">
            <Muted>{t('projects.form.ssh_database_host_hint')}</Muted>
            <div className="flex flex-col gap-4 sm:flex-row">
                <Input
                    label={t('projects.form.host')}
                    placeholder={t('projects.form.ssh_host_placeholder')}
                    name="ssh.host"
                    error={errors?.['ssh.host']}
                    value={data.host}
                    onChange={(e) => onChange({ host: e.target.value })}
                    className="flex-2"
                    icon={ComputerIcon}
                />
                <Input
                    label={t('projects.form.port')}
                    placeholder={t('projects.form.ssh_port_placeholder')}
                    name="ssh.port"
                    error={errors?.['ssh.port']}
                    value={data.port}
                    onChange={(e) => onChange({ port: e.target.value })}
                    type="number"
                    className="flex-1"
                    icon={EthernetPortIcon}
                />
            </div>
            <Input
                label={t('projects.form.ssh_user')}
                placeholder={t('projects.form.ssh_user_placeholder')}
                name="ssh.user"
                error={errors?.['ssh.user']}
                value={data.user}
                onChange={(e) => onChange({ user: e.target.value })}
                icon={UserIcon}
            />
            <FieldSet>
                <FieldLegend variant="label">{t('projects.form.ssh_auth')}</FieldLegend>
                <RadioGroup
                    value={data.auth}
                    onValueChange={(auth) => onChange({ auth: auth as SSHAuth })}
                    className="grid grid-cols-1 gap-2 sm:grid-cols-3"
                >
                    {AUTH_METHODS.map(({ id, icon: Icon }) => (
                        <FieldLabel key={id} htmlFor={`ssh-auth-${id}`}>
                            <Field orientation="horizontal" className="p-3!">
                                <RadioGroupItem value={id} id={`ssh-auth-${id}`} />
                                <FieldTitle>
                                    <Icon className="size-4" />
                                    {t(`projects.form.ssh_auth_${id}`)}
                                </FieldTitle>
                            </Field>
                        </FieldLabel>
                    ))}
                </RadioGroup>
            </FieldSet>
            {data.auth === 'key' && (
                <div className="flex flex-col gap-4 sm:flex-row">
                    <InputFile
                        label={t('projects.form.ssh_id_file')}
                        placeholder={t('projects.form.ssh_id_file_placeholder')}
                        description={t('projects.form.ssh_id_file_description')}
                        name="ssh.id_file"
                        error={errors?.['ssh.id_file']}
                        value={data.id_file}
                        onChange={(id_file) => onChange({ id_file })}
                        showHidden
                        className="flex-3"
                        icon={KeyRoundIcon}
                    />
                    <Input
                        label={t('projects.form.ssh_passphrase')}
                        placeholder={
                            keepsSavedSecrets
                                ? t('projects.form.secret_kept_saved')
                                : t('projects.form.ssh_passphrase_placeholder')
                        }
                        name="ssh.passphrase"
                        type="password"
                        autoComplete="off"
                        error={errors?.['ssh.passphrase']}
                        value={data.passphrase}
                        onChange={(e) => onChange({ passphrase: e.target.value })}
                        className="flex-2"
                        icon={UserKeyIcon}
                    />
                </div>
            )}
            {data.auth === 'agent' && <Muted>{t('projects.form.ssh_auth_agent_description')}</Muted>}
            {data.auth === 'password' && (
                <Input
                    label={t('projects.form.ssh_password')}
                    placeholder={
                        keepsSavedSecrets
                            ? t('projects.form.secret_kept_saved')
                            : t('projects.form.ssh_password_placeholder')
                    }
                    name="ssh.password"
                    type="password"
                    autoComplete="off"
                    error={errors?.['ssh.password']}
                    value={data.password}
                    onChange={(e) => onChange({ password: e.target.value })}
                    icon={UserKeyIcon}
                />
            )}
        </div>
    );
};

export default SSHConfigForm;
