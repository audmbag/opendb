import type { DataUIPart, FileUIPart, ToolUIPart } from 'ai';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { CircleStopIcon, RefreshCcwIcon } from 'lucide-react';
import { useEffect } from 'react';
import ProcessingIndicator from '@/components/ai/processing-indicator';
import PromptInput from '@/components/ai/prompt-input';
import Tool from '@/components/ai/tool';
import UIMessage from '@/components/ai/ui-message';
import {
    Conversation as AiElementConversation,
    ConversationContent,
    ConversationScrollButton,
} from '@/components/ai-elements/conversation';
import Alert from '@/components/alert';
import { useConversation, useConversationMessage } from '@/hooks/use-conversation';

/**
 * The messages of the conversation and the prompt answering them. The tools of the agent, their artifacts and their
 * approvals come with the next steps.
 */
const Conversation = () => {
    const { t } = useLaravelReactI18n();

    const { conversation, initialMessages } = useConversation();

    const {
        pendingMessage,
        clearPendingMessage,
        messages,
        status,
        submitPromptMessage,
        error,
        streamErrorMessage,
        regenerate,
        cancel,
        cancelledMessageIds,
    } = useConversationMessage(conversation, initialMessages);

    const lastUserMessageIndex = messages.findLastIndex((message) => message.role === 'user');

    /**
     * The message typed on the home page is sent once the page is mounted for good: an effect cleaned up before, as
     * StrictMode does, stops the chat and would abort the request just made.
     */
    useEffect(() => {
        if (!pendingMessage || initialMessages.length > 0) {
            return;
        }

        const timeout = window.setTimeout(() => {
            clearPendingMessage();
            void submitPromptMessage(pendingMessage);
        });

        return () => window.clearTimeout(timeout);
    }, [pendingMessage, initialMessages.length, clearPendingMessage, submitPromptMessage]);

    return (
        <>
            <AiElementConversation
                resize="instant"
                initial="instant"
                className="relative size-full mask-[linear-gradient(to_bottom,black_90%,transparent_100%)]"
            >
                <ConversationContent className="m-auto max-w-4xl gap-4 pb-12">
                    {messages.map((message, messageIndex) => {
                        const isLast = messageIndex === messages.length - 1;
                        const lastTextPartIndex = message.parts.findLastIndex((part) => part.type === 'text');
                        const answerText = message.parts
                            .filter((part) => part.type === 'text')
                            .map((part) => part.text)
                            .join('\n\n');
                        const isCancelled =
                            cancelledMessageIds.has(message.id) ||
                            message.parts.some((part) => part.type === 'data-cancelled');
                        const canRetry =
                            status === 'ready' &&
                            (messageIndex === lastUserMessageIndex || (isLast && message.role === 'assistant'));
                        const attachments = message.parts.filter((part) => part.type === 'file') as FileUIPart[];
                        const fromModel = message.parts.filter(
                            (part) => part.type === 'data-provider' || part.type === 'data-model',
                        ) as DataUIPart<{ [key: string]: string }>[];

                        const parts = message.parts.map((part, index) => {
                            if (part.type.startsWith('tool-')) {
                                return <Tool part={part as ToolUIPart} key={(part as ToolUIPart).toolCallId} />;
                            }

                            if (part.type !== 'text') {
                                return null;
                            }

                            const isLastText = index === lastTextPartIndex;

                            return (
                                <UIMessage
                                    key={`${message.id}-${index}`}
                                    message={message}
                                    messageIndex={messageIndex}
                                    attachments={attachments}
                                    part={part}
                                    status={status}
                                    isLast={isLast}
                                    fromModel={fromModel}
                                    hasActions={isLastText}
                                    copyText={answerText}
                                    isCancelled={isLastText && isCancelled}
                                    onRetry={isLastText && canRetry ? regenerate : undefined}
                                />
                            );
                        });

                        // An answer stopped before writing any text still says so, and can be asked again.
                        if (message.role === 'assistant' && isCancelled && lastTextPartIndex === -1) {
                            parts.push(
                                <div
                                    key={`${message.id}-cancelled`}
                                    className="flex items-center gap-1.5 text-sm text-muted-foreground"
                                >
                                    <CircleStopIcon className="size-4" />
                                    {t('ai.messages.interrupted')}
                                </div>,
                            );
                        }

                        return parts;
                    })}

                    <ProcessingIndicator status={status} latestMessage={messages[messages.length - 1]} />

                    {(status === 'error' || error) && (
                        <Alert
                            title={t('common.error')}
                            mode="frame"
                            variant="destructive"
                            message={streamErrorMessage ?? t('ai.messages.generation_failed')}
                            buttons={[
                                {
                                    label: t('common.retry'),
                                    onClick: () => regenerate(),
                                    icon: RefreshCcwIcon,
                                },
                            ]}
                        />
                    )}
                </ConversationContent>
                <ConversationScrollButton className="bottom-8" />
            </AiElementConversation>

            <div className="w-full max-w-4xl">
                <PromptInput
                    suggestions={false}
                    className="[view-transition-name:prompt-input]"
                    onSubmit={submitPromptMessage}
                    loading={status === 'streaming' || status === 'submitted'}
                    onStop={cancel}
                    variant="secondary"
                />
            </div>
        </>
    );
};

export default Conversation;
