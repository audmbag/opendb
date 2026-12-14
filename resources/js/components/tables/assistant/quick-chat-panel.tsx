import { useChat } from '@ai-sdk/react';
import type { DataUIPart, FileUIPart, ToolUIPart, UIMessage as ChatMessage } from 'ai';
import { DefaultChatTransport } from 'ai';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { EraserIcon, MessageSquareTextIcon, MessagesSquareIcon, RefreshCcwIcon } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import ModelSelector from '@/components/ai/model-selector';
import ProcessingIndicator from '@/components/ai/processing-indicator';
import Tool from '@/components/ai/tool';
import UIMessage from '@/components/ai/ui-message';
import { Conversation, ConversationContent, ConversationScrollButton } from '@/components/ai-elements/conversation';
import type { PromptInputMessage } from '@/components/ai-elements/prompt-input';
import {
    PromptInput,
    PromptInputBody,
    PromptInputFooter,
    PromptInputSubmit,
    PromptInputTextarea,
    PromptInputTools,
} from '@/components/ai-elements/prompt-input';
import { Suggestion, Suggestions } from '@/components/ai-elements/suggestion';
import Alert from '@/components/alert';
import { EmptyState } from '@/components/empty-state';
import Button from '@/components/form/button';
import { getLocale } from '@/hooks/use-locale';
import { trans, translateMessage } from '@/lib/i18n';
import type { ServerMessage } from '@/lib/i18n';
import { xsrfToken } from '@/lib/xsrf';
import { useAgentSettingsStore } from '@/store/use-agent-settings-store';
import { tableEndpoint } from '../routes';
import type { TableView } from '../types';
import { viewQuery } from '../view';

type Props = {
    projectId: string;
    table: string;
    view: TableView;
    disabledReason: string | null;
    /**
     * The messages exchanged so far, kept by the tab so that closing the panel does not lose them.
     */
    messages: ChatMessage[];
    onMessagesChange: (messages: ChatMessage[]) => void;
    onAskChat: (question: string) => void;
};

const SUGGESTIONS = [
    'tables.quick_chat.suggestions.matching_rows',
    'tables.quick_chat.suggestions.empty_columns',
    'tables.quick_chat.suggestions.summary',
];

/**
 * The message to show for a request the server refused before streaming, like a model that is no longer available.
 */
function requestErrorMessage(error: Error): string {
    try {
        const body = JSON.parse(error.message) as {
            message?: ServerMessage;
            errors?: Record<string, ServerMessage[]>;
        };

        if (body.errors?.provider || body.errors?.model) {
            return trans('tables.quick_chat.no_model');
        }

        const message = Object.values(body.errors ?? {})[0]?.[0] ?? body.message;

        return message ? translateMessage(trans, message) : error.message;
    } catch {
        return trans('tables.quick_chat.failed');
    }
}

/**
 * A quick question about the table, answered next to its rows without starting a conversation of the chat.
 * The agent knows the structure of the table and the filters of the view, and only reads the database.
 * The messages, tools and input are those of the chat, in a narrower panel.
 */
export default function QuickChatPanel({
    projectId,
    table,
    view,
    disabledReason,
    messages: initialMessages,
    onMessagesChange,
    onAskChat,
}: Props) {
    const { t } = useLaravelReactI18n();
    const [input, setInput] = useState('');
    const [streamError, setStreamError] = useState<string | null>(null);
    const receivedStreamError = useRef<string | null>(null);
    const hasSelectedModel = useAgentSettingsStore((state) => state.selectedModel !== null);
    const currentView = useRef(view);

    useEffect(() => {
        currentView.current = view;
    }, [view]);

    const transport = useMemo(
        () =>
            new DefaultChatTransport({
                headers: () => ({ 'X-XSRF-TOKEN': xsrfToken() ?? '', Accept: 'application/json' }),
                // The filters are those of the moment of the request, in the address as the grid reads its rows:
                // asked after changing them, a question is about the new rows. The model too is the one chosen then.
                prepareSendMessagesRequest: ({ messages }) => {
                    const { selectedModel } = useAgentSettingsStore.getState();

                    return {
                        api: tableEndpoint(
                            projectId,
                            table,
                            'ai/chat',
                            viewQuery(currentView.current, { withPage: false }),
                        ),
                        body: {
                            messages,
                            provider: selectedModel?.providerId ?? null,
                            model: selectedModel?.modelId ?? null,
                            locale: getLocale(),
                        },
                    };
                },
            }),
        [projectId, table],
    );

    const { messages, sendMessage, status, error, stop, setMessages, regenerate } = useChat({
        id: `table-chat:${projectId}:${table}`,
        transport,
        messages: initialMessages,
        onData: (part) => {
            if (part.type === 'data-stream-error') {
                receivedStreamError.current = translateMessage(
                    trans,
                    (part.data as { message: ServerMessage }).message,
                );
            }
        },
        onError: () => {
            setStreamError(receivedStreamError.current);
            receivedStreamError.current = null;
        },
    });

    useEffect(() => {
        onMessagesChange(messages);
    }, [messages, onMessagesChange]);

    const busy = status === 'submitted' || status === 'streaming';

    const ask = (text: string) => {
        const question = text.trim();

        if (!question || busy || disabledReason || !hasSelectedModel) {
            return;
        }

        setStreamError(null);
        setInput('');
        void sendMessage({ text: question });
    };

    const lastQuestion = messages
        .findLast((message) => message.role === 'user')
        ?.parts.find((part) => part.type === 'text')?.text;

    return (
        <div className="flex min-h-0 flex-1 flex-col">
            {messages.length === 0 ? (
                <div className="flex min-h-0 flex-1 flex-col justify-center gap-4 overflow-y-auto px-2 py-4">
                    {disabledReason ? (
                        <Alert variant="warning" title={t('tables.assistant.unavailable')} message={disabledReason} />
                    ) : (
                        <>
                            <EmptyState
                                icon={MessagesSquareIcon}
                                title={t('tables.quick_chat.title', { table })}
                                description={t('tables.quick_chat.description')}
                                className="flex-none p-0"
                            />
                            <Suggestions className="w-full flex-col items-stretch">
                                {SUGGESTIONS.map((suggestion) => (
                                    <Suggestion
                                        key={suggestion}
                                        suggestion={t(suggestion)}
                                        onClick={ask}
                                        disabled={!hasSelectedModel}
                                        className="justify-start rounded-lg"
                                    />
                                ))}
                            </Suggestions>
                        </>
                    )}
                </div>
            ) : (
                <Conversation resize="instant" initial="instant" className="relative min-h-0 flex-1">
                    <ConversationContent className="gap-4 px-2 py-4">
                        {messages.map((message, messageIndex) => {
                            const isLast = messageIndex === messages.length - 1;
                            const attachments = message.parts.filter(
                                (part): part is FileUIPart => part.type === 'file',
                            );
                            const fromModel = message.parts.filter((part) =>
                                part.type.startsWith('data-'),
                            ) as DataUIPart<{ [key: string]: string }>[];

                            return message.parts.map((part, partIndex) => {
                                if (part.type === 'text') {
                                    return (
                                        <UIMessage
                                            key={`${message.id}-${partIndex}`}
                                            message={message}
                                            messageIndex={1}
                                            part={part}
                                            attachments={attachments}
                                            status={status}
                                            isLast={isLast}
                                            fromModel={fromModel}
                                        />
                                    );
                                }

                                if (part.type.startsWith('tool-')) {
                                    return <Tool key={(part as ToolUIPart).toolCallId} part={part as ToolUIPart} />;
                                }

                                return null;
                            });
                        })}

                        <ProcessingIndicator status={status} latestMessage={messages[messages.length - 1]} />

                        {error && (
                            <Alert
                                title={t('common.error')}
                                mode="frame"
                                variant="destructive"
                                message={streamError ?? requestErrorMessage(error)}
                                buttons={[
                                    {
                                        label: t('common.retry'),
                                        icon: RefreshCcwIcon,
                                        onClick: () => regenerate(),
                                    },
                                ]}
                            />
                        )}
                    </ConversationContent>
                    <ConversationScrollButton />
                </Conversation>
            )}

            <div className="flex flex-col gap-2 border-t px-2 py-3">
                <PromptInput onSubmit={(message: PromptInputMessage) => ask(message.text)}>
                    <PromptInputBody>
                        <PromptInputTextarea
                            value={input}
                            onChange={(event) => setInput(event.target.value)}
                            placeholder={disabledReason ?? t('tables.quick_chat.placeholder', { table })}
                            disabled={!!disabledReason}
                            className="min-h-12"
                            aria-label={t('tables.quick_chat.question')}
                        />
                    </PromptInputBody>
                    <PromptInputFooter className="p-2 pt-0">
                        <PromptInputTools>
                            <ModelSelector size="xs" />
                        </PromptInputTools>
                        <PromptInputSubmit
                            aria-label={busy ? t('ai.prompt.stop') : t('ai.prompt.send')}
                            status={status}
                            onStop={stop}
                            disabled={!busy && (!input.trim() || !!disabledReason || !hasSelectedModel)}
                        />
                    </PromptInputFooter>
                </PromptInput>
                {messages.length > 0 && (
                    <div className="flex items-center gap-1">
                        <Button
                            variant="ghost"
                            size="sm"
                            icon={EraserIcon}
                            disabled={busy}
                            onClick={() => {
                                setMessages([]);
                                setStreamError(null);
                            }}
                        >
                            {t('tables.quick_chat.clear')}
                        </Button>
                        {lastQuestion && (
                            <Button
                                variant="ghost"
                                size="sm"
                                icon={MessageSquareTextIcon}
                                disabled={busy}
                                onClick={() => onAskChat(lastQuestion)}
                                tooltip={t('tables.quick_chat.continue_tooltip')}
                            >
                                {t('tables.quick_chat.continue')}
                            </Button>
                        )}
                    </div>
                )}
            </div>
        </div>
    );
}
