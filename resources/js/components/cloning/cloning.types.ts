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

export type Sensitivity = 'low' | 'medium' | 'high' | 'critical';

export type AvailableStrategy = 'keep' | 'fake' | 'hash' | 'mask' | 'null' | 'static' | 'remapping';

export type HashAlgorithm = 'sha256' | 'sha512' | 'sha1' | 'md5';

/** An argument of a Faker method, positional as in Faker. */
export type FakerArgument = string | number | boolean | null;

export type ColumnTransformation =
    | { strategy: 'keep' }
    | { strategy: 'null' }
    | { strategy: 'static'; value: string | number | boolean | null }
    | { strategy: 'fake'; fakerMethod: string; fakerArguments: FakerArgument[] }
    | { strategy: 'hash'; algorithm: HashAlgorithm }
    | { strategy: 'mask'; visibleChars: number; maskChar: string; preserveFormat: boolean }
    | { strategy: 'remapping' };

/**
 * The personal data recognized by the name of a column, named by the page from its key and its group.
 */
export interface DetectedMatcher {
    key: string;
    group: string;
    sensitivity: Sensitivity;
    suggestedTransformation: ColumnTransformation;
}

export type FakerParameterType = 'integer' | 'float' | 'string' | 'boolean' | 'enum' | 'date-expression';

export interface FakerParameter {
    name: string;
    type: FakerParameterType;
    default: FakerArgument;
    nullable: boolean;
    editable: boolean;
    min: number | null;
    max: number | null;
    options: string[] | null;
}

export interface FakerMethodOption {
    fakerMethod: string;
    fakerArguments: FakerArgument[];
    group: string;
    parameters: FakerParameter[];
}

export type FakerCatalog = FakerMethodOption[];

/** A primary key, whose remapping the foreign keys that reference it follow. */
export interface KeyReference {
    table: string;
    column: string;
}

interface CloningColumnBase {
    name: string;
    type: string;
    /** The most characters the column takes, if it says so. */
    maxLength: number | null;
    detectedMatcher: DetectedMatcher | null;
    options: AvailableStrategy[];
    fakerCatalogKey: string | null;
    suggestedFakerMethod: FakerMethodOption | null;
    /** The primary key the column references, whose remapping it follows. */
    references: KeyReference | null;
    /** The column that names the table of the key a polymorphic column references. */
    morphType: string | null;
}

export type CloningColumn = CloningColumnBase & ColumnTransformation;

export interface CloningTable {
    name: string;
    columns: CloningColumn[];
}

/**
 * The automatic anonymisation the server proposes for the source: each column with its transformation.
 */
export interface CloningClientPayload {
    fakerCatalogs: Record<string, FakerCatalog>;
    tables: CloningTable[];
}

export type CloningDraft = {
    /** False until the automatic anonymisation is loaded: every value is kept. */
    automatic: boolean;
    /** The language of the page, which the fake names and addresses take. */
    locale: string;
    tables: Record<string, Record<string, ColumnTransformation>>;
};

/**
 * What the cloning wizard sends to clone the project's database, under the id the page follows it by.
 */
export type CloningPayload = {
    cloningId: string;
    cloningDriverConfig: CloningDriverConfig;
    anonymisation: CloningDraft;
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
    | {
          status: 'success' | 'warning';
          successful: boolean;
          report: CloningReport;
          /** The project now working on the clone: the draft, or a new project cloned from an open one. */
          projectId: string;
      }
    | { status: 'cancelled'; successful: false; report?: undefined };
