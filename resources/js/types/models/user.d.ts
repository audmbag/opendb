import type { BaseModel } from '@/types/models/base-model';
import type { SharedPrivileges } from '@/types/models/privilege';

export type AgentAccessModeSetting = 'read-only' | 'read-write';

export type AgentEffortSetting = 'default' | 'high';

export type ExportFormatSetting = 'sql' | 'csv';

export type ExportCompressionSetting = 'none' | 'zip' | 'gzip' | 'tar';

/**
 * The global settings of the user, saved on the server and read by the agent. Those of the assistant of the diagram come
 * with the diagram.
 */
export interface UserSettings {
    agent: {
        accessMode: AgentAccessModeSetting;
        effort: AgentEffortSetting;
        maxSteps: number;
        maxRows: number;
    };
    export: {
        format: ExportFormatSetting;
        compression: ExportCompressionSetting;
    };
}

export interface User extends BaseModel<number> {
    name: string;
    is_root: boolean;
    settings: UserSettings;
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
