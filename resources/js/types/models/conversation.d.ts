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
