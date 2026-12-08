/**
 * A value quoted when it holds a comma, a quote or a line break, or starts or ends with a space, its quotes doubled.
 */
const csvValue = (value: string): string =>
    /[",\r\n]|^\s|\s$/.test(value) ? `"${value.replaceAll('"', '""')}"` : value;

/**
 * Rows as CSV, with a header line: a value holding a comma, a quote or a line break is quoted.
 */
export function toCsv(header: string[], rows: string[][]): string {
    return [header, ...rows].map((row) => row.map(csvValue).join(',')).join('\n');
}
