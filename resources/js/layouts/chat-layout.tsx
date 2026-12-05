import React from 'react';
import ChatSideBar from '@/components/chat/chat-side-bar';
import { SidebarInset, SidebarProvider } from '@/components/ui/sidebar';

/**
 * The frame of the chat: the list of the conversations beside the page. The panel of the artifacts comes with the
 * tools of the agent.
 */
export default function ChatLayout({ children }: { children: React.ReactNode }) {
    return (
        <SidebarProvider className="relative flex h-full min-h-auto w-full flex-col gap-2">
            <div className="flex w-full flex-1 overflow-hidden rounded-lg border">
                <div className="relative flex h-full w-full">
                    <ChatSideBar />
                    <SidebarInset className="min-w-0">
                        <div className="flex flex-1 flex-col overflow-auto">{children}</div>
                    </SidebarInset>
                </div>
            </div>
        </SidebarProvider>
    );
}
