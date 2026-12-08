import type { BaseModel } from '@/types/models/base-model';

/**
 * A conversation of the user with the agent of a project, its messages coming with its page.
 */
export interface Conversation extends BaseModel {
    /**
     * Null while the model writes it, just after the conversation starts.
     */
    title: string | null;
    project_id: string;
    user_id: number;
    is_archived: boolean;
}

export interface ConversationSearchResult extends Conversation {
    /**
     * The passage around the search in the first message containing it, null when only the title matches.
     */
    excerpt: string | null;
}

/**
 * An archived conversation as the settings of the project list it, archived when it was last changed.
 */
export interface ArchivedConversation extends Pick<
    Conversation,
    'id' | 'project_id' | 'title' | 'created_at' | 'updated_at'
> {
    messages_count: number;
}
