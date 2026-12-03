import type { DriverConfig } from '@/types/databases';
import type { BaseModel } from '@/types/models/base-model';

export interface Project extends BaseModel {
    name: string;
    description: string;
    path: string;
    driver_config?: DriverConfig;
    status: 'draft' | 'inactive';
    /** Whether the user may change or delete the project, given with the recent projects. */
    can_manage?: boolean;
}
