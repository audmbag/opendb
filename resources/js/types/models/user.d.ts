import type { BaseModel } from '@/types/models/base-model';

export interface User extends BaseModel<number> {
    name: string;
    is_root: boolean;
}

/**
 * The props every page receives from the server.
 */
export type SharedProps = {
    name: string;
    /**
     * `defaultPassword`: whether the user still has the password every installation starts with.
     */
    auth: { user: User; defaultPassword: boolean };
};
