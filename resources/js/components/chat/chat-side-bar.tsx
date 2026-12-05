import { router, usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { Loader, MessageSquareTextIcon, PlusCircleIcon } from 'lucide-react';
import { useEffect, useMemo } from 'react';
import { useHotkeys } from 'react-hotkeys-hook';
import { EmptyState } from '@/components/empty-state';
import type { SidebarMenuItemType } from '@/components/sidebar-menu-item';
import SidebarMenuItem from '@/components/sidebar-menu-item';
import {
    Sidebar,
    SidebarContent,
    SidebarGroup,
    SidebarGroupContent,
    SidebarGroupLabel,
    SidebarHeader,
    SidebarMenu,
    SidebarTrigger,
    useSidebar,
} from '@/components/ui/sidebar';
import { conversationUrl, useConversation } from '@/hooks/use-conversation';
import { useConversationTitle } from '@/hooks/use-conversation-title';
import { useConversationStore } from '@/store/use-conversation-store';
import type { Conversation } from '@/types/models/conversation';
import type { Project } from '@/types/models/project';

/**
 * A conversation of the list, whose title is waited for while it is being generated.
 */
const ConversationMenuItem = ({
    conversation,
    ...props
}: { conversation: Conversation } & Omit<SidebarMenuItemType, 'label' | 'loading'>) => {
    const { t } = useLaravelReactI18n();
    const title = useConversationTitle(conversation);

    return <SidebarMenuItem {...props} label={title ?? t('conversations.generating_title')} loading={title === null} />;
};

/**
 * The conversations of the user in the project. Renaming, archiving and deleting them come with the next steps.
 */
const Conversations = () => {
    const { t } = useLaravelReactI18n();
    const { open } = useSidebar();
    const { loadConversations, loadConversationsRequest } = useConversation();
    const conversations = useConversationStore((state) => state.conversations);

    useEffect(() => {
        loadConversations();
    }, [loadConversations]);

    if (loadConversationsRequest.processing) {
        return (
            <SidebarGroupContent>
                <div className="flex w-full justify-center">
                    <Loader className="size-4 animate-spin" />
                </div>
            </SidebarGroupContent>
        );
    }

    return (
        <SidebarGroupContent className="flex min-h-0 flex-1 flex-col">
            {conversations.length > 0 ? (
                <>
                    <SidebarGroupLabel>{t('conversations.recent')}</SidebarGroupLabel>
                    <SidebarMenu className="no-scrollbar min-h-0 flex-1 overflow-y-auto">
                        {conversations.map((conversation) => (
                            <ConversationMenuItem
                                key={conversation.id}
                                conversation={conversation}
                                hiddenOnSidebarClosed
                                viewTransition
                                href={conversationUrl(conversation.project_id, conversation.id)}
                            />
                        ))}
                    </SidebarMenu>
                </>
            ) : open ? (
                <EmptyState
                    icon={MessageSquareTextIcon}
                    description={t('conversations.empty_history')}
                    className="p-0 pt-8"
                />
            ) : null}
        </SidebarGroupContent>
    );
};

export default function ChatSideBar() {
    const { t } = useLaravelReactI18n();
    const projectId = usePage<{ project: Project }>().props.project.id;

    const items = useMemo<SidebarMenuItemType[]>(
        () => [
            {
                label: t('conversations.new'),
                icon: PlusCircleIcon,
                shortcut: ['Alt', 'N'],
                variant: 'outline',
                href: `/${projectId}`,
                viewTransition: true,
            },
        ],
        [projectId, t],
    );

    // Browsers keep Ctrl+N for themselves, whatever the page does: it only reaches windows without a browser interface.
    useHotkeys(
        ['alt+n', 'mod+n'],
        () => router.visit(`/${projectId}`, { viewTransition: true }),
        {
            enableOnFormTags: true,
            preventDefault: true,
        },
        [projectId],
    );

    return (
        <Sidebar className="absolute hidden h-full flex-1 overflow-hidden md:flex" collapsible="icon">
            <SidebarHeader className="flex flex-row flex-wrap justify-end gap-2">
                <SidebarTrigger aria-label={t('common.toggle_sidebar')} />
            </SidebarHeader>
            <SidebarContent className="overflow-hidden">
                <SidebarGroup className="shrink-0">
                    <SidebarGroupContent>
                        <SidebarMenu>
                            {items.map((item) => (
                                <SidebarMenuItem key={item.label} {...item} />
                            ))}
                        </SidebarMenu>
                    </SidebarGroupContent>
                </SidebarGroup>
                <SidebarGroup className="min-h-0 flex-1">
                    <Conversations />
                </SidebarGroup>
            </SidebarContent>
        </Sidebar>
    );
}
