/**
 * The database a project's database is cloned into, as the first step of the cloning wizard sends it.
 */
export type CloningDriverConfig = {
    driver_id: string;
    host?: string;
    port?: string;
    username?: string;
    password?: string;
    database: string;
    create_database_if_not_exists?: boolean;
};

/**
 * The switches of the cloning.
 */
export type CloningConfigurationData = {
    enforce_column_types: boolean;
    disable_fk_checks: boolean;
    drop_unknown_tables: boolean;
    drop_extra_columns: boolean;
    break_on_failure: boolean;
};

/**
 * What the cloning wizard sends to clone the project's database, under the id the page follows it by.
 */
export type CloningPayload = {
    cloningId: string;
    cloningDriverConfig: CloningDriverConfig;
    options: CloningConfigurationData;
    agentDisabled: string[];
    cloningDisabled: string[];
};

export type ClonedTableStatus =
    | 'transferred'
    | 'failed'
    | 'skipped_by_flag'
    | 'skipped_by_cascade'
    | 'skipped_by_schema_failure'
    | 'skipped_by_failure';

export type ClonedTable = {
    name: string;
    status: ClonedTableStatus;
    rows: number;
    expectedRows: number | null;
    error: string | null;
    durationMs: number;
};

/**
 * What the server tells once the cloning is over.
 */
export type CloningReport = {
    status: 'success' | 'warning';
    successful: boolean;
    source: string;
    target: string;
    tables: ClonedTable[];
    totalRows: number;
    durationSeconds: number;
    warnings: string[];
};

export type CloningResponse =
    | { status: 'success' | 'warning'; successful: boolean; report: CloningReport }
    | { status: 'cancelled'; successful: false; report?: undefined };
