import { useHttp } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { PlugIcon } from 'lucide-react';
import type React from 'react';
import { useState } from 'react';
import { toast } from 'sonner';
import Button from '@/components/form/button';
import Input from '@/components/form/input';
import KeyValue from '@/components/form/key-value';
import type { KeyValueItemData } from '@/components/ui/key-value';
import { trans, translateErrors, translateMessage } from '@/lib/i18n';
import type { TranslatableMessage } from '@/lib/i18n';
import type { Provider } from '@/types/models/provider';

type ConnectionForm = {
    id: string;
    label: string;
    api_url: string;
    api_key: string;
};

/**
 * How the fields are named in the messages of the server.
 */
const ATTRIBUTES: Partial<Record<string, string>> = {
    id: 'attributes.provider_id',
    label: 'attributes.provider_label',
    api_url: 'attributes.api_url',
    api_key: 'attributes.api_key',
};

/**
 * The first error of the models of a custom provider, each one named by its position in the list.
 */
const modelsError = (errors: Record<string, string | undefined>): string | undefined => {
    const field = Object.keys(errors).find((name) => name === 'models' || name.startsWith('models.'));

    if (!field) {
        return undefined;
    }

    return translateErrors(
        { [field]: errors[field] },
        { [field]: field === 'models' ? 'attributes.models' : 'attributes.model_id' },
    )[field];
};

/**
 * The provider could not be reached: its message names it, with the cause given by the server below.
 */
const showConnectionError = (message: string): void => {
    let translatable: TranslatableMessage | null = null;

    try {
        translatable = JSON.parse(message) as TranslatableMessage;
    } catch {
        // A message without parameters is a key.
    }

    const params = translatable?.params && !Array.isArray(translatable.params) ? translatable.params : {};

    toast.error(translateMessage(trans, translatable ?? message), {
        description: typeof params.error === 'string' ? params.error : undefined,
        duration: 10000,
    });
};

/**
 * The key of a provider, or the address and the models of a custom one, shown as a page of the models settings.
 */
const ConnectProviderForm = ({
    provider,
    onCancel,
    onSuccess,
}: {
    provider?: Provider;
    onCancel: () => void;
    onSuccess: () => void;
}) => {
    const { t } = useLaravelReactI18n();
    const isOllama = provider?.id === 'ollama';
    const [rows, setRows] = useState<KeyValueItemData[]>([]);

    const form = useHttp<ConnectionForm, { message: TranslatableMessage }>({
        id: '',
        label: '',
        api_url: provider?.api_url ?? '',
        api_key: '',
    });
    const allErrors = form.errors as Record<string, string | undefined>;
    const errors = translateErrors(allErrors, ATTRIBUTES);

    const submit = (event: React.FormEvent) => {
        event.preventDefault();

        const options = {
            onSuccess: (response: { message: TranslatableMessage }) => {
                toast.success(translateMessage(t, response.message));
                onSuccess();
            },
            onError: (errors: Record<string, string>) => {
                if (errors.connection) {
                    showConnectionError(errors.connection);
                }
            },
        };

        if (provider) {
            form.transform((data) => ({ api_key: data.api_key, api_url: data.api_url }));
            void form.patch(`/providers/${encodeURIComponent(provider.id)}`, options).catch(() => null);

            return;
        }

        // The rows left empty are dropped: each other one is a model, by its id and the name the settings show.
        form.transform((data) => ({
            ...data,
            models: rows
                .filter((row) => row.key.trim() !== '')
                .map((row) => ({ id: row.key.trim(), label: row.value.trim() })),
        }));
        void form.post('/providers', options).catch(() => null);
    };

    const field = (name: keyof ConnectionForm) => ({
        name,
        value: form.data[name],
        onChange: (event: React.ChangeEvent<HTMLInputElement>) => {
            form.setData(name, event.target.value);
            form.clearErrors(name);
        },
        error: errors[name],
    });

    return (
        <form className="flex flex-col gap-4" onSubmit={submit}>
            {provider ? (
                <>
                    <Input
                        label={t(
                            isOllama ? 'settings.providers.optional_api_key' : 'settings.providers.provider_api_key',
                            { provider: provider.label },
                        )}
                        placeholder={t('settings.providers.paste_key')}
                        description={t(
                            isOllama
                                ? 'settings.providers.api_key_optional_description'
                                : 'settings.providers.api_key_description',
                            { provider: provider.label },
                        )}
                        autoComplete="off"
                        {...field('api_key')}
                    />
                    {isOllama && (
                        <Input
                            label={t('settings.providers.api_url')}
                            placeholder={t('settings.providers.api_url_placeholder')}
                            {...field('api_url')}
                        />
                    )}
                </>
            ) : (
                <>
                    <Input
                        label={t('settings.providers.id')}
                        placeholder={t('settings.providers.id_placeholder')}
                        description={t('settings.providers.id_description')}
                        {...field('id')}
                    />
                    <Input
                        label={t('settings.providers.label')}
                        placeholder={t('settings.providers.label_placeholder')}
                        {...field('label')}
                    />
                    <Input
                        label={t('settings.providers.api_url')}
                        placeholder={t('settings.providers.api_url_placeholder')}
                        {...field('api_url')}
                    />
                    <Input
                        label={t('settings.providers.api_key')}
                        placeholder={t('settings.providers.api_key_placeholder')}
                        autoComplete="off"
                        {...field('api_key')}
                    />
                    <KeyValue
                        label={t('settings.providers.models')}
                        description={t('settings.providers.models_description')}
                        keyPlaceholder={t('settings.providers.model_id_placeholder')}
                        valuePlaceholder={t('settings.providers.model_label_placeholder')}
                        addLabel={t('settings.providers.add_model')}
                        minItems={1}
                        value={rows}
                        onValueChange={setRows}
                        error={modelsError(allErrors)}
                    />
                </>
            )}
            <div className="flex items-end justify-end gap-2 pt-2">
                <Button variant="secondary" onClick={onCancel} disabled={form.processing}>
                    {t('common.cancel')}
                </Button>
                <Button icon={PlugIcon} type="submit" processing={form.processing}>
                    {t('settings.models.connect')}
                </Button>
            </div>
        </form>
    );
};

export default ConnectProviderForm;
