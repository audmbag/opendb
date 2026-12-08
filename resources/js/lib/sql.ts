/**
 * The keywords of MySQL, MariaDB, PostgreSQL and SQLite, written in capitals wherever they appear.
 */
const KEYWORDS = words(`
    add after all alter analyze and any as asc auto_increment autoincrement before begin between both by cascade case
    change check collate column commit constraint create cross current_date current_time current_timestamp database
    default deferrable deferred delete desc describe distinct do drop each else end engine escape except exists
    explain false fetch filter first following for foreign from full generated glob grant group having if ignore
    ilike immediate in index inner insert intersect into is isnull join key last lateral left like limit lock
    materialized match modify natural next no not notnull nothing null nulls of offset on only or order outer over
    partition pragma preceding primary range recursive references regexp rename replace restrict returning revoke
    right rollback row rows savepoint schema select sequence set show similar some start stored table temporary temp
    then ties to transaction trigger true truncate unbounded union unique unsigned update using vacuum values view
    virtual when where window with without zerofill
    bigint bigserial blob bool boolean bytea character datetime decimal double float int integer longblob longtext
    mediumint mediumtext numeric precision smallint smallserial tinyint tinytext varbinary varchar varying
`);

/**
 * The types that are also common column names: written in capitals only where they are a type, after the name of a
 * column (`created_at timestamp`) or in a cast (`AS date`).
 */
const AMBIGUOUS_TYPES = words(
    'binary bit char date enum interval json jsonb real serial text time timestamp timestamptz uuid year zone',
);

/**
 * The functions, written in capitals only when they are called: a column may be named `count` or `max`.
 */
const FUNCTIONS = words(`
    abs avg cast ceil coalesce concat count date_trunc extract floor greatest group_concat ifnull least length lower
    max min now nullif round string_agg substr substring sum trim upper
`);

function words(list: string): Set<string> {
    return new Set(list.split(/\s+/).filter(Boolean));
}

/**
 * The words after which a table is named. MySQL compares table names with their case on Linux, so the name is kept
 * as written even when it is also a keyword, like a table named `date`.
 */
const BEFORE_TABLE = new Set(['from', 'join', 'into', 'update', 'table', 'references']);

/**
 * The keywords that may still follow those words: `CREATE TABLE IF NOT EXISTS`, `FROM ONLY`, `JOIN LATERAL`…
 */
const AFTER_TABLE_KEYWORDS = words('if not exists only lateral');

/**
 * The SQL with its keywords in capitals. String literals, quoted identifiers, comments, parameters, qualified names
 * and table names are kept as they are, so the statement still runs the same way.
 */
export function uppercaseSqlKeywords(sql: string): string {
    let result = '';
    let index = 0;
    /**
     * The previous word, null after a symbol other than a space, with whether it was a keyword.
     */
    let previous: { word: string; keyword: boolean } | null = null;
    let expectsTable = false;

    const copyUntil = (end: number) => {
        result += sql.slice(index, end);
        index = end;
    };

    while (index < sql.length) {
        const char = sql[index];
        const next = sql[index + 1];

        if (char === "'" || char === '"' || char === '`') {
            let end = index + 1;

            while (end < sql.length) {
                if (sql[end] === '\\' && char === "'") {
                    end += 2;
                } else if (sql[end] === char) {
                    // A doubled quote is an escaped quote, not the end of the literal.
                    if (sql[end + 1] === char) {
                        end += 2;
                    } else {
                        end++;
                        break;
                    }
                } else {
                    end++;
                }
            }

            copyUntil(end);
            // A quoted identifier can be followed by its type: `body` TEXT.
            previous = char === "'" ? null : { word: '', keyword: false };
            expectsTable = false;
        } else if (char === '-' && next === '-') {
            const end = sql.indexOf('\n', index);
            copyUntil(end === -1 ? sql.length : end);
        } else if (char === '/' && next === '*') {
            const end = sql.indexOf('*/', index + 2);
            copyUntil(end === -1 ? sql.length : end + 2);
        } else if (char === '$' && /^\$\w*\$/.test(sql.slice(index))) {
            // A dollar-quoted string of PostgreSQL: $$…$$ or $tag$…$tag$.
            const tag = /^\$\w*\$/.exec(sql.slice(index))![0];
            const end = sql.indexOf(tag, index + tag.length);
            copyUntil(end === -1 ? sql.length : end + tag.length);
        } else if (/[A-Za-z_]/.test(char)) {
            const word = /^[A-Za-z_][\w$]*/.exec(sql.slice(index))![0];
            const lower = word.toLowerCase();
            const before = sql[index - 1];
            const after = sql.slice(index + word.length).trimStart()[0];
            const isNamePart = before === '.' || before === ':' || before === '@' || sql[index + word.length] === '.';
            const isTableName: boolean = expectsTable && !AFTER_TABLE_KEYWORDS.has(lower);
            const previousWord: string | null = previous === null ? null : previous.word;
            const previousKeyword: boolean = previous !== null && previous.keyword;
            const isKeyword: boolean =
                KEYWORDS.has(lower) ||
                (FUNCTIONS.has(lower) && after === '(') ||
                (AMBIGUOUS_TYPES.has(lower) && previous !== null && (!previous.keyword || previous.word === 'as')) ||
                // TIMESTAMP WITH TIME ZONE, TIME WITHOUT TIME ZONE.
                (lower === 'time' &&
                    (previousWord === 'with' || previousWord === 'without') &&
                    /^\s+zone\b/i.test(sql.slice(index + word.length))) ||
                (lower === 'zone' && previousWord === 'time' && previousKeyword);
            const capitalized: boolean = isKeyword && !isNamePart && !isTableName;

            result += capitalized ? word.toUpperCase() : word;
            index += word.length;
            // `ON UPDATE` is followed by an action of a foreign key or CURRENT_TIMESTAMP, not by a table.
            const namesTable: boolean = BEFORE_TABLE.has(lower) && !(lower === 'update' && previous?.word === 'on');
            expectsTable = isTableName ? false : namesTable || (expectsTable && AFTER_TABLE_KEYWORDS.has(lower));
            previous = isNamePart ? null : { word: lower, keyword: capitalized };
        } else {
            if (!/\s/.test(char)) {
                previous = null;
                expectsTable = false;
            }

            result += char;
            index++;
        }
    }

    return result;
}

/**
 * The Markdown of an answer with the keywords of its SQL blocks in capitals, including a block still being streamed.
 */
export function uppercaseSqlBlocks(markdown: string): string {
    return markdown.replace(
        /(```sql[^\n]*\n)([\s\S]*?)(```|$)/gi,
        (_, opening: string, code: string, closing: string) => `${opening}${uppercaseSqlKeywords(code)}${closing}`,
    );
}

/**
 * The input of a tool call with the keywords of its query in capitals, as the chat shows it.
 */
export function withUppercaseQuery(input: unknown): unknown {
    if (input !== null && typeof input === 'object' && 'query' in input && typeof input.query === 'string') {
        return { ...input, query: uppercaseSqlKeywords(input.query) };
    }

    return input;
}

export const isMysql = (driver: string): boolean => driver === 'mysql' || driver === 'mariadb';

/**
 * A table or column name as the database reads it whatever it holds: backticks for MySQL and MariaDB, double quotes
 * for PostgreSQL and SQLite, the quote doubled inside the name.
 */
export function quoteIdentifier(name: string, driver: string): string {
    const quote = isMysql(driver) ? '`' : '"';

    return `${quote}${name.replaceAll(quote, quote + quote)}${quote}`;
}
