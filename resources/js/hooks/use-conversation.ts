import { useChat } from '@ai-sdk/react';
import { router, useHttp, usePage } from '@inertiajs/react';
import type { ToolUIPart, UIMessage } from 'ai';
import { DefaultChatTransport } from 'ai';
import { Trash2Icon } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { PromptInputMessage } from '@/components/ai-elements/prompt-input';
import AlertDialog from '@/components/alert-dialog';
import { getLocale } from '@/hooks/use-locale';
import { useProjectSettingsDialog } from '@/hooks/use-project-settings-modal';
import { responseMessage } from '@/lib/http-errors';
import { trans, translateError, translateMessage } from '@/lib/i18n';
import type { ServerMessage } from '@/lib/i18n';
import { registerProjectWork } from '@/lib/project-activity';
import { xsrfToken } from '@/lib/xsrf';
import { useAgentSettingsStore } from '@/store/use-agent-settings-store';
import { useConversationStore } from '@/store/use-conversation-store';
import type { Conversation } from '@/types/models/conversation';
import type { Project } from '@/types/models/project';

type SingleConversationResponse = {
    conversation: Conversation;
};

type StreamErrorData = {
    /**
     * A `{key, params}` translated by the page, the server having no translations of its own.
     */
    message: ServerMessage;
};

export const conversationUrl = (projectId: string, conversationId: string): string =>
    `/${projectId}/chat/${conversationId}`;

/**
 * The messages without the files joined before the last message of the user: the server reads them from the
 * conversation it keeps, and sending them again would weigh on every message.
 */
const withoutEarlierFiles = (messages: UIMessage[]): UIMessage[] => {
    const lastUserMessageIndex = messages.findLastIndex((message) => message.role === 'user');

    return messages.map((message, index) =>
        index === lastUserMessageIndex || !message.parts.some((part) => part.type === 'file')
            ? message
            : { ...message, parts: message.parts.filter((part) => part.type !== 'file') },
    );
};

const useConversationMessage = (conversation: Conversation, initialMessages: UIMessage[]) => {
    const transport = useMemo(() => {
        return new DefaultChatTransport({
            api: `/conversations/${conversation.id}/chat`,
            headers: () => ({ 'X-XSRF-TOKEN': xsrfToken() ?? '' }),
            // Read on every request, so retries and approval responses use the current settings too.
            body: () => {
                const { accessMode, effort, selectedModel } = useAgentSettingsStore.getState();

                return {
                    access_mode: accessMode,
                    effort,
                    provider: selectedModel?.providerId ?? null,
                    model: selectedModel?.modelId ?? null,
                    locale: getLocale(),
                };
            },
            prepareSendMessagesRequest: ({ id, messages, body, trigger, messageId }) => ({
                body: { ...body, id, messages: withoutEarlierFiles(messages), trigger, messageId },
            }),
        });
    }, [conversation.id]);

    const pendingMessage = useConversationStore((state) => state.pendingMessage);
    const clearPendingMessage = useConversationStore((state) => state.clearPendingMessage);

    /**
     * The decisions already sent, so that a batch of approvals resumes the answer once.
     */
    const sentApprovalBatchesRef = useRef<Set<string>>(new Set());

    /**
     * Resume the answer once the user decided every call waiting for an approval in it.
     */
    const sendAutomaticallyWhen = useCallback(({ messages }: { messages: UIMessage[] }) => {
        const last = messages[messages.length - 1];

        if (!last || last.role !== 'assistant') {
            return false;
        }

        const toolParts = last.parts.filter((part): part is ToolUIPart => part.type.startsWith('tool-'));

        if (toolParts.some((part) => part.state === 'approval-requested')) {
            return false;
        }

        const batchKey = toolParts
            .flatMap((part) => (part.state === 'approval-responded' ? [part.approval.id] : []))
            .sort()
            .join(',');

        if (batchKey === '' || sentApprovalBatchesRef.current.has(batchKey)) {
            return false;
        }

        sentApprovalBatchesRef.current.add(batchKey);

        return true;
    }, []);

    /**
     * The server sends the message explaining a stream error just before the error itself,
     * so it is held until the error tells it belongs to the failed request.
     */
    const receivedStreamErrorMessageRef = useRef<string | null>(null);
    const [streamErrorMessage, setStreamErrorMessage] = useState<string | null>(null);

    const { messages, sendMessage, status, error, regenerate, addToolApprovalResponse, stop } = useChat({
        id: conversation.id,
        transport: transport,
        messages: initialMessages,
        sendAutomaticallyWhen,
        onData: (part) => {
            if (part.type === 'data-stream-error') {
                receivedStreamErrorMessageRef.current = translateMessage(trans, (part.data as StreamErrorData).message);
            }
        },
        onError: () => {
            setStreamErrorMessage(receivedStreamErrorMessageRef.current);
            receivedStreamErrorMessageRef.current = null;
        },
    });

    // Leaving the project stops the answer: the server is asked by the disconnection, the page stops reading it here.
    const answering = status === 'submitted' || status === 'streaming';

    useEffect(() => {
        if (!answering) {
            return;
        }

        return registerProjectWork({
            describe: () => ({ answering: true }),
            stop: () => void stop(),
        });
    }, [answering, stop]);

    const submitPromptMessage = useCallback(
        async (message: PromptInputMessage) => {
            if (message.text.trim()) {
                await sendMessage(message);
            }
        },
        [sendMessage],
    );

    const cancelRequest = useHttp<null, null>();

    /**
     * The answers stopped since the page opened: those saved before are marked by a `data-cancelled` part.
     */
    const [cancelledMessageIds, setCancelledMessageIds] = useState<ReadonlySet<string>>(new Set());

    /**
     * Stop reading the answer at once, and ask the server to stop the agent: the answer keeps what it wrote.
     */
    const cancel = useCallback(() => {
        const latestMessage = messages[messages.length - 1];

        void cancelRequest.post(`/conversations/${conversation.id}/cancel`);
        void stop();

        if (latestMessage?.role === 'assistant') {
            setCancelledMessageIds((ids) => new Set(ids).add(latestMessage.id));
        }
    }, [cancelRequest, conversation.id, messages, stop]);

    /**
     * Answer the last message of the user again: the server forgets the previous answer.
     */
    const retry = useCallback(() => {
        setStreamErrorMessage(null);
        void regenerate();
    }, [regenerate]);

    return {
        pendingMessage,
        clearPendingMessage,
        messages,
        status,
        submitPromptMessage,
        error,
        streamErrorMessage,
        regenerate: retry,
        addToolApprovalResponse,
        cancel,
        cancelledMessageIds,
    };
};

const useConversation = () => {
    const {
        props: { project, conversation, initialMessages },
    } = usePage<{
        project: Project;
        conversation: Conversation;
        initialMessages: UIMessage[];
    }>();

    const conversations = useConversationStore((state) => state.conversations);
    const fillConversations = useConversationStore((state) => state.fill);
    const addConversation = useConversationStore((state) => state.add);
    const removeConversation = useConversationStore((state) => state.remove);
    const renameConversation = useConversationStore((state) => state.rename);
    const setPendingMessage = useConversationStore((state) => state.setPendingMessage);

    const loadConversationsRequest = useHttp<null, { data: Conversation[] }>();
    const startConversationRequest = useHttp<
        { message: string; provider: string | null; model: string | null },
        SingleConversationResponse
    >({
        message: '',
        provider: null,
        model: null,
    });

    const archiveConversationsRequest = useHttp<null, null>();
    const updateConversationsRequest = useHttp<{ title: string }, SingleConversationResponse>({
        title: '',
    });

    // The request methods of useHttp keep their identity between renders, unlike the object holding them.
    const { get: getConversations } = loadConversationsRequest;
    const { setData: setStartData, post: postStart } = startConversationRequest;
    const { patch: patchConversation, delete: deleteConversation } = archiveConversationsRequest;
    const { setData: setUpdateData, post: postUpdate } = updateConversationsRequest;

    const { open: openProjectSettings } = useProjectSettingsDialog();

    const projectId = project.id;

    const loadConversations = useCallback(() => {
        void getConversations(`/${projectId}/conversations`, {
            onSuccess: ({ data }) => {
                fillConversations(data);
            },
        });
    }, [getConversations, fillConversations, projectId]);

    /**
     * Start a conversation and open it: its page sends the message once mounted, while the server writes its title.
     */
    const startConversation = useCallback(
        (message: PromptInputMessage) => {
            setPendingMessage(message);

            const { selectedModel } = useAgentSettingsStore.getState();

            setStartData({
                message: message.text,
                provider: selectedModel?.providerId ?? null,
                model: selectedModel?.modelId ?? null,
            });

            postStart(`/${projectId}/conversations`, {
                onSuccess: ({ conversation }) => {
                    addConversation(conversation);
                    router.visit(conversationUrl(projectId, conversation.id), { viewTransition: true });
                },
                onError: () => {
                    setPendingMessage(null);
                    toast.error(trans('conversations.start_failed'), {
                        description: trans('conversations.start_failed_description'),
                    });
                },
                onHttpException: (response) => {
                    setPendingMessage(null);
                    toast.error(trans('conversations.start_failed'), {
                        description: responseMessage(response) ?? trans('common.unexpected_error'),
                    });
                },
            }).catch(() => null);
        },
        [addConversation, postStart, projectId, setPendingMessage, setStartData],
    );

    /**
     * Leave the conversation once it is put away or deleted, when it is the one open: another one stays where it is.
     */
    const leave = useCallback(
        (left: Conversation) => {
            if (left.id === conversation?.id) {
                router.visit(`/${projectId}`, { viewTransition: true });
            }
        },
        [conversation?.id, projectId],
    );

    const archive = useCallback(
        (archived: Conversation) => {
            void patchConversation(`/conversations/${archived.id}/archive`, {
                onSuccess: () => {
                    removeConversation(archived);
                    toast.success(trans('conversations.archived'), {
                        description: trans('conversations.archived_description'),
                        action: {
                            label: trans('conversations.see_archives'),
                            onClick: () => openProjectSettings('archives'),
                        },
                    });
                    leave(archived);
                },
            });
        },
        [leave, openProjectSettings, patchConversation, removeConversation],
    );

    const remove = useCallback(
        async (deleted: Conversation) => {
            const confirmation = await AlertDialog.call({
                title: trans('conversations.delete_title'),
                icon: Trash2Icon,
                variant: 'destructive',
                description: trans('conversations.delete_description'),
            });

            if (!confirmation) {
                return;
            }

            await deleteConversation(`/conversations/${deleted.id}`, {
                onSuccess: () => {
                    removeConversation(deleted);
                    toast.success(trans('conversations.deleted'));
                    leave(deleted);
                },
            });
        },
        [deleteConversation, leave, removeConversation],
    );

    const update = useCallback(
        (renamed: Conversation, data: { title: string }, onError?: () => void) => {
            setUpdateData('title', data.title);

            void postUpdate(`/conversations/${renamed.id}`, {
                onSuccess: (response) => {
                    renameConversation(response.conversation.id, response.conversation.title ?? '');
                    toast.success(trans('conversations.title_updated'));
                },
                onError: (errors) => {
                    toast.error(
                        trans('common.error_with_message', {
                            message: translateError(trans, 'title', errors.title) ?? '',
                        }),
                    );
                    onError?.();
                },
            });
        },
        [postUpdate, renameConversation, setUpdateData],
    );

    return {
        project,
        conversation,
        initialMessages,

        conversations,
        startConversation,
        loadConversations,
        startConversationRequest,
        loadConversationsRequest,
        updateConversationsRequest,
        archive,
        remove,
        update,
    };
};

export { useConversation, useConversationMessage };
