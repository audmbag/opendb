import type { BaseModel } from '@/types/models/base-model';
import type { SharedPrivileges } from '@/types/models/privilege';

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
     * `defaultPassword`: whether the user still has the password every installation starts with, and `privileges` what
     * they may do.
     */
    auth: { user: User; defaultPassword: boolean; privileges: SharedPrivileges | null };
};
