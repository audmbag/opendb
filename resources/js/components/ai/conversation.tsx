import type { DataUIPart, FileUIPart, ToolUIPart, UIMessage as AiUIMessage } from 'ai';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { CircleStopIcon, RefreshCcwIcon } from 'lucide-react';
import { useCallback, useEffect, useMemo } from 'react';
import { createPortal } from 'react-dom';
import ApprovalFormRenderer from '@/components/ai/approval-form-renderer';
import MailFormRenderer from '@/components/ai/mail-form-renderer';
import ArtifactPreviewButton from '@/components/ai/artifact-preview-button';
import Confirmation from '@/components/ai/confirmation';
import ArtifactPanel from '@/components/ai/artifacts/artifact-panel';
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
import { useChatLayout } from '@/hooks/use-chat-layout';
import { useConversation, useConversationMessage } from '@/hooks/use-conversation';
import { ConversationPromptProvider } from '@/hooks/use-conversation-prompt';
import { useAgentSettingsStore } from '@/store/use-agent-settings-store';
import type { CustomOutputToolUIPart } from '@/types/agent';
import { AgentTools, ArtifactableTools } from '@/types/agent';

/**
 * The artifacts of a message whose call succeeded, with the output of their tool call decoded. A plan that could not be
 * computed is still shown, with the error of the engine.
 */
const messageArtifactables = (message: AiUIMessage): CustomOutputToolUIPart[] =>
    message.parts.flatMap((part) => {
        const toolPart = part as ToolUIPart;

        if (!(ArtifactableTools as string[]).includes(toolPart.type) || toolPart.state !== 'output-available') {
            return [];
        }

        let output: { success?: boolean } = {};

        try {
            output = JSON.parse(toolPart.output as string);
        } catch {
            /* empty */
        }

        return output.success || toolPart.type === AgentTools.ExplainQuery
            ? [{ ...toolPart, output } as CustomOutputToolUIPart]
            : [];
    });

/**
 * The messages of the conversation and the prompt answering them, or the call waiting for the approval of the user, and
 * the artifacts of the agent in the data preview. The form of a new row and that of a mail come with their tools.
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
        addToolApprovalResponse,
        cancel,
        cancelledMessageIds,
    } = useConversationMessage(conversation, initialMessages);

    const { dataPreviewElement } = useChatLayout();

    const lastUserMessageIndex = messages.findLastIndex((message) => message.role === 'user');

    const conversationArtifacts = useMemo(
        () =>
            messages.flatMap((message, messageIndex) => {
                const isMessageSaved = messageIndex !== messages.length - 1 || status === 'ready';

                return messageArtifactables(message)
                    .filter((part) => part.output.success)
                    .map((part) => ({ part, isMessageSaved }));
            }),
        [messages, status],
    );

    const hasSelectedModel = useAgentSettingsStore((state) => state.selectedModel !== null);

    const approvalRequestPart = useMemo(
        () =>
            messages[messages.length - 1]?.parts.find(
                (part): part is ToolUIPart =>
                    part.type.startsWith('tool-') && (part as ToolUIPart).state === 'approval-requested',
            ),
        [messages],
    );

    const handleApprovalResponse = useCallback(
        ({ id, approved }: { id: string; approved: boolean }) => void addToolApprovalResponse({ id, approved }),
        [addToolApprovalResponse],
    );

    const conversationPrompt = useMemo(
        () => ({
            sendPrompt:
                status === 'ready' && hasSelectedModel
                    ? (text: string) => void submitPromptMessage({ text, files: [] })
                    : null,
        }),
        [hasSelectedModel, status, submitPromptMessage],
    );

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
        <ConversationPromptProvider value={conversationPrompt}>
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
                        const artifactables = messageArtifactables(message);
                        const isMessageSaved = !isLast || status === 'ready';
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
                                    artifactables={isLastText ? artifactables : undefined}
                                    hasActions={isLastText}
                                    copyText={answerText}
                                    isCancelled={isLastText && isCancelled}
                                    onRetry={isLastText && canRetry ? regenerate : undefined}
                                />
                            );
                        });

                        // An answer that wrote no text still shows its artifacts.
                        if (lastTextPartIndex === -1 && artifactables.length > 0) {
                            parts.push(
                                <ArtifactPreviewButton
                                    key={`${message.id}-artifacts`}
                                    artifactables={artifactables}
                                    isMessageSaved={isMessageSaved}
                                />,
                            );
                        }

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
                {approvalRequestPart?.type === AgentTools.CreateRecord ? (
                    <ApprovalFormRenderer
                        key={approvalRequestPart.toolCallId}
                        part={approvalRequestPart}
                        onApprovalResponded={handleApprovalResponse}
                    />
                ) : approvalRequestPart?.type === AgentTools.SendMail ? (
                    <MailFormRenderer
                        key={approvalRequestPart.toolCallId}
                        part={approvalRequestPart}
                        onApprovalResponded={handleApprovalResponse}
                    />
                ) : approvalRequestPart ? (
                    <Confirmation
                        key={approvalRequestPart.toolCallId}
                        part={approvalRequestPart}
                        approvalReason={approvalRequestPart.approval?.requestReason}
                        onApprovalResponded={handleApprovalResponse}
                    />
                ) : (
                    <PromptInput
                        suggestions={false}
                        className="[view-transition-name:prompt-input]"
                        onSubmit={submitPromptMessage}
                        loading={status === 'streaming' || status === 'submitted'}
                        onStop={cancel}
                        variant="secondary"
                    />
                )}
            </div>

            {dataPreviewElement &&
                createPortal(<ArtifactPanel artifacts={conversationArtifacts} />, dataPreviewElement)}
        </ConversationPromptProvider>
    );
};

export default Conversation;
