import { useHttp } from '@inertiajs/react';
import { useCallback, useMemo, useState } from 'react';
import { toast } from 'sonner';
import { trans, translateMessage } from '@/lib/i18n';
import type { TranslatableMessage } from '@/lib/i18n';
import { useProviderStore } from '@/store/use-provider-store';
import type { Provider } from '@/types/models/provider';

/**
 * The AI providers of the instance, loaded once into their store, with their connection and their models.
 */
const useProvider = () => {
    const { get, processing } = useHttp<null, { data: Provider[] }>();
    const { delete: deleteRequest } = useHttp<null, { message: TranslatableMessage }>();
    const { post: toggleModelRequest, processing: toggleModelProcessing } = useHttp<null, { status: boolean }>();
    const { post: refreshRequest, processing: refreshing } = useHttp<
        null,
        { message: TranslatableMessage; models: Provider['models'] }
    >();

    const [disconnectingId, setDisconnectingId] = useState<string | undefined>();

    const providers = useProviderStore((state) => state.providers);
    const setProviders = useProviderStore((state) => state.setProviders);

    const loadData = useCallback(
        (reload: boolean = false) => {
            if (!reload && useProviderStore.getState().providers.length > 0) {
                return;
            }

            void get('/providers', {
                onSuccess: (response) => setProviders(response.data),
                onError: () => {
                    toast.error(trans('settings.models.load_failed'), {
                        description: trans('settings.models.load_failed_description'),
                        id: 'load-provider-error',
                    });
                },
                onNetworkError: () => {
                    toast.error(trans('settings.models.load_failed'), {
                        description: trans('common.check_connection'),
                        id: 'load-provider-error',
                    });
                },
            }).catch(() => null);
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [setProviders],
    );

    const disconnect = useCallback(
        (provider: Provider) => {
            setDisconnectingId(provider.id);

            void deleteRequest(`/providers/${encodeURIComponent(provider.id)}`, {
                onSuccess: ({ message }) => {
                    loadData(true);
                    toast.success(trans('settings.models.disconnected'), {
                        description: translateMessage(trans, message),
                    });
                },
                onError: () => toast.error(trans('settings.models.disconnect_failed')),
                onFinish: () => setDisconnectingId(undefined),
            }).catch(() => null);
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [loadData],
    );

    const connectedProviders = useMemo(() => providers.filter((provider) => provider.is_connected), [providers]);

    const disconnectedProviders = useMemo(() => providers.filter((provider) => !provider.is_connected), [providers]);

    /**
     * Offers the model in the chat, or stops offering it. The providers are read from the store when the answer
     * arrives, so that a switch flipped meanwhile is kept.
     */
    const toggleProvider = useCallback(
        (providerId: string, modelId: string, mutationCallback?: (status: boolean, error: boolean) => void) => {
            const query = new URLSearchParams({ modelId });

            void toggleModelRequest(`/providers/toggle-model/${encodeURIComponent(providerId)}?${query}`, {
                onSuccess: ({ status }) => {
                    setProviders(
                        useProviderStore.getState().providers.map((provider) =>
                            provider.id === providerId
                                ? {
                                      ...provider,
                                      models: provider.models.map((model) =>
                                          model.id === modelId ? { ...model, active: status } : model,
                                      ),
                                  }
                                : provider,
                        ),
                    );

                    mutationCallback?.(status, false);
                },
                onError: () => {
                    toast.error(trans('common.error'));
                    mutationCallback?.(false, true);
                },
            }).catch(() => null);
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [setProviders],
    );

    /**
     * Lists again the models of a connected provider, for those it added or removed since it was connected.
     */
    const refreshModels = useCallback(
        (provider: Provider, onRefreshed?: (models: Provider['models']) => void) => {
            void refreshRequest(`/providers/${encodeURIComponent(provider.id)}/refresh`, {
                onSuccess: ({ message, models }) => {
                    setProviders(
                        useProviderStore
                            .getState()
                            .providers.map((known) => (known.id === provider.id ? { ...known, models } : known)),
                    );
                    onRefreshed?.(models);
                    toast.success(translateMessage(trans, message));
                },
                onError: (errors) => {
                    const error = Object.values(errors)[0];

                    toast.error(trans('settings.models.refresh_failed'), {
                        description: error ? translateMessage(trans, error) : undefined,
                    });
                },
                onNetworkError: () => {
                    toast.error(trans('settings.models.refresh_failed'), {
                        description: trans('common.check_connection'),
                    });
                },
            }).catch(() => null);
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [setProviders],
    );

    return {
        loadData,
        refreshModels,
        refreshing,
        disconnect,
        disconnectingId,
        processing,
        connectedProviders,
        disconnectedProviders,
        toggleProvider,
        toggleModelProcessing,
    };
};

export { useProvider };
