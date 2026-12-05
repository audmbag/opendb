/**
 * A value of a cell as the server sends it: bytes come as hexadecimal text, integers past 2^53 as text.
 */
export type CellValue = string | number | boolean | null;

export type RecordKey = Record<string, CellValue>;

/**
 * A row with the rows it references and the number of rows referencing it.
 */
export type InspectedRecord = {
    table: string;
    primaryKey: string[];
    key: RecordKey;
    values: Record<string, CellValue>;
    outgoing: { columns: string[]; table: string; key: RecordKey }[];
    incoming: { table: string; columns: string[]; key: RecordKey; count: number }[];
};
