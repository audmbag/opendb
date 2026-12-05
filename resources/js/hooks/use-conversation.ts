import { useChat } from '@ai-sdk/react';
import { router, useHttp, usePage } from '@inertiajs/react';
import type { ToolUIPart, UIMessage } from 'ai';
import { DefaultChatTransport } from 'ai';
import { useCallback, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { PromptInputMessage } from '@/components/ai-elements/prompt-input';
import { getLocale } from '@/hooks/use-locale';
import { trans, translateMessage } from '@/lib/i18n';
import type { ServerMessage } from '@/lib/i18n';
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

    // The request methods of useHttp keep their identity between renders, unlike the object holding them.
    const { get: getConversations } = loadConversationsRequest;
    const { setData: setStartData, post: postStart } = startConversationRequest;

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
                onHttpException: () => {
                    setPendingMessage(null);
                    toast.error(trans('conversations.start_failed'), {
                        description: trans('common.unexpected_error'),
                    });
                },
            }).catch(() => null);
        },
        [addConversation, postStart, projectId, setPendingMessage, setStartData],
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
    };
};

export { useConversation, useConversationMessage };
