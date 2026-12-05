import type { ChatStatus, DataUIPart, FileUIPart, TextUIPart, UIMessage as AiUIMessage } from 'ai';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { CheckIcon, CircleStopIcon, CopyIcon, RefreshCcwIcon } from 'lucide-react';
import { memo, useCallback, useState } from 'react';
import ArtifactPreviewButton from '@/components/ai/artifact-preview-button';
import AttachmentItem from '@/components/ai/attachment-item';
import { markdownTableComponents } from '@/components/ai/markdown-table';
import { Attachments } from '@/components/ai-elements/attachments';
import {
    Message,
    MessageAction,
    MessageActions,
    MessageContent,
    MessageResponse,
} from '@/components/ai-elements/message';
import { useSyntaxTheme } from '@/hooks/use-syntax-theme';
import { uppercaseSqlBlocks } from '@/lib/sql';
import { cn } from '@/lib/utils';
import type { CustomOutputToolUIPart } from '@/types/agent';

type Props = {
    message: AiUIMessage;
    messageIndex: number;
    /**
     * The files the user joined to the message.
     */
    attachments: FileUIPart[];
    part: TextUIPart;
    status: ChatStatus;
    isLast?: boolean;
    fromModel: DataUIPart<{ [key: string]: string }>[];
    /**
     * Whether the user stopped this answer before its end.
     */
    isCancelled?: boolean;
    /**
     * Answer the last message of the user again, given on the last messages of the conversation only.
     */
    onRetry?: () => void;
    /**
     * Whether the actions follow this text, false for a text the answer goes on after, so they show once at its end.
     */
    hasActions?: boolean;
    /**
     * The text the copy action copies, the whole answer when it is written in several parts.
     */
    copyText?: string;
    /**
     * The artifacts of the answer, shown below its last text.
     */
    artifactables?: CustomOutputToolUIPart[];
};

const CopyAction = memo(({ content }: { content: string }) => {
    const { t } = useLaravelReactI18n();
    const [copied, setCopied] = useState(false);

    const handleClick = useCallback(async () => {
        if (copied) {
            return;
        }

        setCopied(true);
        await navigator.clipboard.writeText(content);
        setTimeout(() => setCopied(false), 2000);
    }, [content, copied]);

    return (
        <MessageAction label={t('common.copy')} onClick={handleClick} tooltip={t('ai.messages.copy')}>
            {copied ? (
                <CheckIcon className="size-4 text-muted-foreground" />
            ) : (
                <CopyIcon className="size-4 text-muted-foreground" />
            )}
        </MessageAction>
    );
});

/**
 * A text of a message, after the files joined to it, with the artifacts of the answer and the actions on it once
 * written.
 */
const UIMessage = ({
    message,
    attachments,
    part,
    status,
    isLast,
    fromModel,
    messageIndex,
    isCancelled = false,
    onRetry,
    hasActions = true,
    copyText,
    artifactables,
}: Props) => {
    const { t } = useLaravelReactI18n();
    const { definition: syntaxTheme } = useSyntaxTheme();

    return (
        <Message from={message.role} className={cn('group', { 'mt-8': messageIndex === 0 })}>
            {attachments.length > 0 && (
                <Attachments variant="grid">
                    {attachments.map((attachment, index) => (
                        <AttachmentItem
                            // The URL holds the whole file: the position names it.
                            key={`${message.id}-file-${index}`}
                            attachment={{
                                ...attachment,
                                id: attachment.filename ?? `${message.id}-file-${index}`,
                            }}
                        />
                    ))}
                </Attachments>
            )}
            {/* An answer spans the whole message, so that its tables do too, whatever the length of its text. */}
            <MessageContent className={cn({ 'w-full': message.role === 'assistant' })}>
                {/* MessageResponse redraws only for a new text: the key redraws it for a new syntax theme. */}
                <MessageResponse
                    key={syntaxTheme.value}
                    shikiTheme={[syntaxTheme.light, syntaxTheme.dark]}
                    components={markdownTableComponents}
                >
                    {uppercaseSqlBlocks(part.text)}
                </MessageResponse>
            </MessageContent>

            {artifactables && artifactables.length > 0 && (
                <ArtifactPreviewButton artifactables={artifactables} isMessageSaved={!isLast || status === 'ready'} />
            )}

            {hasActions && (!isLast || status === 'ready') && (
                <MessageActions className={cn({ 'justify-end': message.role === 'user' })}>
                    <CopyAction content={copyText ?? part.text} />
                    {onRetry && (
                        <MessageAction
                            label={t('common.retry')}
                            onClick={onRetry}
                            tooltip={message.role === 'user' ? t('ai.messages.resend') : t('ai.messages.regenerate')}
                        >
                            <RefreshCcwIcon className="size-4 text-muted-foreground" />
                        </MessageAction>
                    )}
                    <span className="text-sm text-muted-foreground">
                        {fromModel.map((info) => info.data).join('/')}
                    </span>
                    {isCancelled && (
                        <span className="flex items-center gap-1 text-sm text-muted-foreground">
                            <CircleStopIcon className="size-3.5" />
                            {t('ai.messages.interrupted')}
                        </span>
                    )}
                </MessageActions>
            )}
        </Message>
    );
};

export default UIMessage;
