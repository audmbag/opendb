import { Head } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { ShapesIcon } from 'lucide-react';
import Conversation from '@/components/ai/conversation';
import Button from '@/components/form/button';
import { H6 } from '@/components/typograpfy/typography';
import { SidebarTrigger } from '@/components/ui/sidebar';
import { Skeleton } from '@/components/ui/skeleton';
import { useChatLayout } from '@/hooks/use-chat-layout';
import { useConversation } from '@/hooks/use-conversation';
import { useConversationTitle } from '@/hooks/use-conversation-title';

/**
 * A conversation with the agent, and the button that opens the panel of its artifacts. Renaming, archiving and
 * deleting it come with the next steps.
 */
const ChatDiscussion = () => {
    const { t } = useLaravelReactI18n();
    const { conversation } = useConversation();
    const { dataPreviewOpen, toggleDataPreview } = useChatLayout();

    /**
     * Null while the model writes the title of a conversation just started.
     */
    const title = useConversationTitle(conversation);

    return (
        <>
            <Head title={title ?? t('conversations.new_conversation')} />
            <div className="absolute top-0 left-0 z-10 flex w-full justify-between bg-background/5 py-2 pr-6 pl-4 backdrop-blur-xs">
                <div className="flex min-h-8 items-center gap-2">
                    <SidebarTrigger className="md:hidden" aria-label={t('common.toggle_sidebar')} />
                    {title === null ? (
                        <Skeleton className="h-5 w-48" aria-label={t('conversations.generating_title')} />
                    ) : (
                        <H6 className="px-1">{title}</H6>
                    )}
                </div>
                <Button
                    icon={ShapesIcon}
                    variant="secondary"
                    size="icon-sm"
                    tooltip={dataPreviewOpen ? t('conversations.hide_artifacts') : t('conversations.show_artifacts')}
                    onClick={toggleDataPreview}
                />
            </div>
            <div className="flex w-full flex-1 flex-col items-center overflow-auto">
                <Conversation key={conversation.id} />
            </div>
        </>
    );
};

export default ChatDiscussion;
