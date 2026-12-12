//! Rejects the SQL the privileges of the user do not allow, like MySQL checks a statement against the privileges of its
//! account.
//!
//! Like the other guards, it is a syntax guard, not a SQL parser, and it refuses whenever it cannot tell. A user holding
//! the privileges of a statement on the whole project runs it untouched. A user holding privileges on some tables only
//! must hold them on every table the query spells: the tables a statement changes need the privilege of the statement,
//! and any other table it spells, even in a text value, needs SELECT. A view is checked by its own name, not by the
//! tables it reads.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use crate::ai::tools::english::message;
use crate::ai::tools::guards::{cites, reads_system_catalog, runs_dynamic_sql};
use crate::privileges::{Privilege, PrivilegeLevel, TableAccess, TablePrivileges};

/// Why the privileges of the user refuse a query or an operation, explained like MySQL does.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum Denial {
    #[error("privileges.errors.denied")]
    Denied {
        privilege: Privilege,
        user: String,
        table: String,
    },
    #[error("privileges.errors.denied_project")]
    DeniedOnProject { privilege: Privilege, user: String },
    #[error("privileges.errors.statement")]
    Statement,
    #[error("privileges.errors.several_targets")]
    SeveralTargets(Privilege),
    #[error("privileges.errors.nested_write")]
    NestedWrite,
    #[error("privileges.errors.system_catalog")]
    SystemCatalog,
    #[error("privileges.errors.dynamic_sql")]
    DynamicSql,
    #[error("privileges.errors.other_database")]
    OtherDatabase(String),
    #[error("database.guards.stacked")]
    SeveralStatements,
}

impl Denial {
    pub fn key(&self) -> &'static str {
        match self {
            Denial::Denied { .. } => "privileges.errors.denied",
            Denial::DeniedOnProject { .. } => "privileges.errors.denied_project",
            Denial::Statement => "privileges.errors.statement",
            Denial::SeveralTargets(_) => "privileges.errors.several_targets",
            Denial::NestedWrite => "privileges.errors.nested_write",
            Denial::SystemCatalog => "privileges.errors.system_catalog",
            Denial::DynamicSql => "privileges.errors.dynamic_sql",
            Denial::OtherDatabase(_) => "privileges.errors.other_database",
            Denial::SeveralStatements => "database.guards.stacked",
        }
    }

    fn params(&self) -> Vec<(&'static str, String)> {
        match self {
            Denial::Denied { privilege, user, table } => vec![
                ("privilege", privilege.keyword()),
                ("user", user.clone()),
                ("table", table.clone()),
            ],
            Denial::DeniedOnProject { privilege, user } => {
                vec![("privilege", privilege.keyword()), ("user", user.clone())]
            }
            Denial::SeveralTargets(privilege) => vec![("privilege", privilege.keyword())],
            Denial::OtherDatabase(name) => vec![("name", name.clone())],
            _ => Vec::new(),
        }
    }

    /// The refusal as the `{key, params}` the page translates.
    pub fn translatable(&self) -> Value {
        let params: serde_json::Map<String, Value> = self
            .params()
            .into_iter()
            .map(|(name, value)| (name.to_owned(), Value::String(value)))
            .collect();

        json!({ "key": self.key(), "params": params })
    }

    /// The refusal as the JSON text the page translates.
    pub fn message(&self) -> String {
        self.translatable().to_string()
    }

    /// The refusal in English, for the agent, which reads English whatever the language of the user.
    pub fn english(&self) -> String {
        let params = self.params();
        let replacements: Vec<(&str, &str)> = params.iter().map(|(name, value)| (*name, value.as_str())).collect();

        message(self.key(), &replacements)
    }
}

/// The comments and spaces before the first keyword.
static LEADING_NOISE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?s)^(?:\s+|--[^\n]*(?:\n|$)|#[^\n]*(?:\n|$)|/\*.*?\*/)+"));

/// The EXPLAIN keyword and its options, after which the statement is the one explained.
static EXPLAIN: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)^EXPLAIN\b(?:\s+(?:QUERY\s+PLAN|ANALY[SZ]E|VERBOSE|EXTENDED|PARTITIONS|FORMAT\s*=\s*\w+)\b|\s*\([^)]*\))*\s*",
    )
});

/// A name, quoted or not, possibly qualified by its schema.
const NAME: &str =
    r#"((?:`[^`]+`|"[^"]+"|\[[^\]]+\]|[\p{L}\p{N}_$]+)(?:\s*\.\s*(?:`[^`]+`|"[^"]+"|\[[^\]]+\]|[\p{L}\p{N}_$]+))*)"#;

/// The parts a qualified name is made of.
static NAME_PART: LazyLock<Regex> = LazyLock::new(|| pattern(r#"`([^`]+)`|"([^"]+)"|\[([^\]]+)\]|([\p{L}\p{N}_$]+)"#));

/// The words that are not a write nested in a query: the functions named like a statement, the locking reads, the
/// actions of a foreign key and the upserts, whose privileges the statement itself requires.
static NOT_NESTED_WRITES: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)\b(?:REPLACE|INSERT)\s*\(|\bFOR\s+(?:NO\s+KEY\s+)?UPDATE\b|\bON\s+(?:DELETE|UPDATE)\b|\bON\s+DUPLICATE\s+KEY\s+UPDATE\b|\bDO\s+UPDATE\b|\bOR\s+REPLACE\b",
    )
});

static NESTED_WRITE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\b(INSERT|UPDATE|DELETE|REPLACE|MERGE)\b"));

static FIRST_WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*\w+"));

static INTO: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\bINTO\b"));

static STRUCTURE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^(?:CREATE|ALTER|DROP|TRUNCATE)\b"));

static READS_ROWS: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\b(?:WHERE|RETURNING)\b"));

/// Where a FROM list starts, and the clauses after which it ends.
static FROM: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?is)\bFROM\b"));
static FROM_LIST_END: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?is)\b(?:WHERE|GROUP|HAVING|ORDER|LIMIT|UNION|EXCEPT|INTERSECT|WINDOW|RETURNING|SET|VALUES|FOR)\b|\)|;")
});

static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&format!(
        r"(?i)\b(?:JOIN|INTO|UPDATE|TABLE|USING)\s+(?:ONLY\s+|LATERAL\s+)?{NAME}"
    ))
});
static LISTED: LazyLock<Regex> = LazyLock::new(|| pattern(&format!(r"(?i)(?:^|,)\s*(?:ONLY\s+|LATERAL\s+)?{NAME}")));

/// The syntax engines do not read alike (backslashes, comments, dollar quoting, brackets), where a quote may not open a
/// text value.
static AMBIGUOUS_SYNTAX: LazyLock<Regex> = LazyLock::new(|| pattern(r"\\|/\*|--|#|`|\[|\$\w*\$"));
static TEXT_VALUE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"'[^']*'|"[^"]*""#));

/// What a statement needs, and on which tables.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    /// It only reads the tables it spells.
    Reads,
    /// It only describes the tables it spells.
    Inspects,
    /// It changes the tables it names.
    Targets,
    /// It may change every table it spells.
    Cited,
    /// It needs its privileges on the whole project.
    Project,
}

struct Classification {
    privileges: Vec<Privilege>,
    mode: Mode,
    targets: Vec<String>,
}

/// Refuse the query the privileges of the user do not allow. `known` holds every table of the database of the project,
/// hidden ones included, and `schemas` the names that may qualify one of its tables, like the name of its database.
pub fn assert_allowed(sql: &str, access: &TableAccess, known: &[String], schemas: &[&str]) -> Result<(), Denial> {
    let privileges = &access.privileges;

    if privileges.unrestricted {
        return Ok(());
    }

    let statement = LEADING_NOISE.replace(sql, "");
    let statement = EXPLAIN.replace(&statement, "").into_owned();

    let Some(Classification {
        privileges: required,
        mode,
        mut targets,
    }) = classify(&statement)
    else {
        if holds_on_project(privileges, Privilege::for_level(PrivilegeLevel::Project)) {
            return Ok(());
        }

        return Err(Denial::Statement);
    };

    let nested = nested_writes(&statement, mode);

    if holds_on_project(
        privileges,
        required.iter().chain(&nested).copied().chain([Privilege::Select]),
    ) {
        return Ok(());
    }

    if has_several_statements(&statement) {
        return Err(Denial::SeveralStatements);
    }

    if reads_system_catalog(&statement) {
        return Err(Denial::SystemCatalog);
    }

    if runs_dynamic_sql(&statement) {
        return Err(Denial::DynamicSql);
    }

    if !holds_on_project(privileges, nested.iter().copied()) {
        return Err(Denial::NestedWrite);
    }

    assert_no_other_database(&statement, known, schemas)?;

    let cited: Vec<String> = known.iter().filter(|table| cites(&statement, table)).cloned().collect();
    let denied = |privilege: Privilege, table: &str| Denial::Denied {
        privilege,
        user: access.user.clone(),
        table: table.to_owned(),
    };
    let denied_on_project = |privilege: Privilege| Denial::DeniedOnProject {
        privilege,
        user: access.user.clone(),
    };

    if mode == Mode::Cited {
        if cited.is_empty()
            && let Some(&privilege) = required
                .iter()
                .find(|privilege| !privileges.allows_on_project(**privilege))
        {
            return Err(denied_on_project(privilege));
        }

        for &privilege in &required {
            if let Some(table) = cited.iter().find(|table| !privileges.allows(privilege, Some(table))) {
                return Err(if cited.len() > 1 {
                    Denial::SeveralTargets(privilege)
                } else {
                    denied(privilege, table)
                });
            }
        }

        targets.clone_from(&cited);
    }

    if mode == Mode::Project {
        if let Some(&privilege) = required
            .iter()
            .find(|privilege| !privileges.allows_on_project(**privilege))
        {
            return Err(denied_on_project(privilege));
        }
    } else {
        for table in &targets {
            if let Some(&privilege) = required
                .iter()
                .find(|privilege| !privileges.allows(**privilege, Some(table)))
            {
                return Err(denied(privilege, table));
            }
        }
    }

    if mode == Mode::Inspects && cited.is_empty() {
        return Err(Denial::SystemCatalog);
    }

    // Like MySQL, a change reading the rows it changes, through a WHERE or a RETURNING, also needs SELECT on them.
    let reads_targets = mode != Mode::Project && READS_ROWS.is_match(&statement);
    let target_names: Vec<String> = targets.iter().map(|table| table.to_lowercase()).collect();

    for table in &cited {
        let is_target = target_names.contains(&table.to_lowercase());

        if (!is_target || reads_targets) && !privileges.allows(Privilege::Select, Some(table)) {
            return Err(denied(Privilege::Select, table));
        }
    }

    Ok(())
}

/// What the statement needs and on which tables, or none when it is not a statement the guard knows.
fn classify(statement: &str) -> Option<Classification> {
    static PATTERNS: LazyLock<Vec<(Regex, Kind)>> = LazyLock::new(|| {
        [
            (r"(?i)^(?:SELECT|WITH|VALUES|TABLE)\b".to_owned(), Kind::Reads),
            (r"(?i)^(?:SHOW|DESCRIBE|DESC|PRAGMA)\b".to_owned(), Kind::Inspects),
            (
                format!(
                    r"(?i)^INSERT\s+(?:(?:LOW_PRIORITY|DELAYED|HIGH_PRIORITY|IGNORE|OR\s+(?:ROLLBACK|ABORT|REPLACE|FAIL|IGNORE))\s+)*(?:INTO\s+)?{NAME}"
                ),
                Kind::Insert,
            ),
            (
                format!(r"(?i)^REPLACE\s+(?:(?:LOW_PRIORITY|DELAYED)\s+)*(?:INTO\s+)?{NAME}"),
                Kind::Replace,
            ),
            (
                format!(r"(?is)^UPDATE\s+(?:(?:LOW_PRIORITY|IGNORE|ONLY|OR\s+\w+)\s+)*{NAME}(.*?)\bSET\b"),
                Kind::Update,
            ),
            (
                format!(r"(?i)^DELETE\s+(?:(?:LOW_PRIORITY|QUICK|IGNORE)\s+)*FROM\s+(?:ONLY\s+)?{NAME}(\s*(?:\.\s*\*\s*)?,)?"),
                Kind::DeleteFrom,
            ),
            (r"(?i)^DELETE\b".to_owned(), Kind::Delete),
            (
                format!(
                    r"(?i)^CREATE\s+(?:OR\s+REPLACE\s+)?(?:(?:GLOBAL|LOCAL)\s+)?(?:TEMP(?:ORARY)?\s+)?(?:UNLOGGED\s+)?(?:TABLE|VIEW|MATERIALIZED\s+VIEW)\s+(?:IF\s+NOT\s+EXISTS\s+)?{NAME}"
                ),
                Kind::Create,
            ),
            (
                format!(r"(?is)^CREATE\s+(?:UNIQUE\s+|FULLTEXT\s+|SPATIAL\s+)?INDEX\b.*?\bON\s+(?:ONLY\s+)?{NAME}"),
                Kind::Index,
            ),
            (format!(r"(?is)^DROP\s+INDEX\b.*?\bON\s+{NAME}"), Kind::Index),
            (r"(?i)^DROP\s+INDEX\b".to_owned(), Kind::IndexOfProject),
            (
                format!(r"(?i)^ALTER\s+(?:TABLE|VIEW)\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?{NAME}"),
                Kind::Alter,
            ),
            (r"(?i)^RENAME\s+TABLE\b".to_owned(), Kind::Rename),
            (
                r"(?is)^DROP\s+(?:TEMPORARY\s+)?(?:TABLE|VIEW|MATERIALIZED\s+VIEW)\s+(?:IF\s+EXISTS\s+)?(.+?)(?:\s+(?:CASCADE|RESTRICT))?\s*;?\s*$".to_owned(),
                Kind::Drop,
            ),
            (
                r"(?is)^TRUNCATE\s+(?:TABLE\s+)?(?:ONLY\s+)?(.+?)(?:\s+(?:RESTART|CONTINUE)\s+IDENTITY)?(?:\s+(?:CASCADE|RESTRICT))?\s*;?\s*$".to_owned(),
                Kind::Drop,
            ),
        ]
        .into_iter()
        .map(|(source, kind)| (pattern(&source), kind))
        .collect()
    });

    let (captures, kind) = PATTERNS
        .iter()
        .find_map(|(pattern, kind)| pattern.captures(statement).map(|captures| (captures, *kind)))?;
    let group = |index: usize| captures.get(index).map_or("", |group| group.as_str());
    let result = |privileges: Vec<Privilege>, mode: Mode, targets: Vec<&str>| Classification {
        privileges,
        mode,
        targets: targets.into_iter().map(unqualified).collect(),
    };
    let matches = |source: &str| pattern(source).is_match(statement);

    Some(match kind {
        Kind::Reads => result(vec![Privilege::Select], Mode::Reads, vec![]),
        Kind::Inspects => result(vec![Privilege::Select], Mode::Inspects, vec![]),
        Kind::Insert => {
            let mut privileges = vec![Privilege::Insert];

            if matches(r"(?i)^INSERT\s+OR\s+REPLACE\b") {
                privileges.push(Privilege::Delete);
            }

            if matches(r"(?i)\bON\s+DUPLICATE\s+KEY\s+UPDATE\b|\bDO\s+UPDATE\b") {
                privileges.push(Privilege::Update);
            }

            result(privileges, Mode::Targets, vec![group(1)])
        }
        Kind::Replace => result(
            vec![Privilege::Insert, Privilege::Delete],
            Mode::Targets,
            vec![group(1)],
        ),
        Kind::Update if pattern(r"(?i),|\bJOIN\b").is_match(group(2)) => {
            result(vec![Privilege::Update], Mode::Cited, vec![])
        }
        Kind::Update => result(vec![Privilege::Update], Mode::Targets, vec![group(1)]),
        Kind::DeleteFrom if !group(2).is_empty() => result(vec![Privilege::Delete], Mode::Cited, vec![]),
        Kind::DeleteFrom => result(vec![Privilege::Delete], Mode::Targets, vec![group(1)]),
        Kind::Delete => result(vec![Privilege::Delete], Mode::Cited, vec![]),
        Kind::Create => result(vec![Privilege::Create], Mode::Project, vec![group(1)]),
        Kind::Index => result(vec![Privilege::Index], Mode::Targets, vec![group(1)]),
        Kind::IndexOfProject => result(vec![Privilege::Index], Mode::Project, vec![]),
        Kind::Alter => result(vec![Privilege::Alter], Mode::Targets, vec![group(1)]),
        Kind::Rename => result(vec![Privilege::Alter], Mode::Cited, vec![]),
        Kind::Drop => result(
            vec![Privilege::Drop],
            Mode::Targets,
            group(1).split(',').map(str::trim).collect(),
        ),
    })
}

/// The kind of statement a pattern of [`classify`] recognizes.
#[derive(Clone, Copy)]
enum Kind {
    Reads,
    Inspects,
    Insert,
    Replace,
    Update,
    DeleteFrom,
    Delete,
    Create,
    Index,
    IndexOfProject,
    Alter,
    Rename,
    Drop,
}

/// The privileges of the writes a query holds besides its own statement, like a DELETE in a WITH of PostgreSQL or the
/// table a SELECT INTO creates. The text values are left out when every engine reads them alike.
fn nested_writes(statement: &str, mode: Mode) -> Vec<Privilege> {
    if !matches!(mode, Mode::Reads | Mode::Targets | Mode::Cited) || STRUCTURE.is_match(statement) {
        return Vec::new();
    }

    let body = without_text_values(statement);
    let body = FIRST_WORD.replace(&body, "");
    let body = NOT_NESTED_WRITES.replace_all(&body, " ");
    let mut privileges: Vec<Privilege> = NESTED_WRITE
        .captures_iter(&body)
        .flat_map(|captures| match captures[1].to_uppercase().as_str() {
            "INSERT" => vec![Privilege::Insert],
            "UPDATE" => vec![Privilege::Update],
            "DELETE" => vec![Privilege::Delete],
            "REPLACE" => vec![Privilege::Insert, Privilege::Delete],
            _ => vec![Privilege::Insert, Privilege::Update, Privilege::Delete],
        })
        .collect();

    if mode == Mode::Reads && INTO.is_match(&body) {
        privileges.push(Privilege::Create);
    }

    privileges.sort();
    privileges.dedup();

    privileges
}

/// Refuse the tables qualified by another database or schema than the project's, which its privileges do not describe.
fn assert_no_other_database(statement: &str, known: &[String], schemas: &[&str]) -> Result<(), Denial> {
    let mut references: Vec<&str> = REFERENCE
        .captures_iter(statement)
        .filter_map(|captures| captures.get(1).map(|name| name.as_str()))
        .collect();

    for list in from_lists(statement) {
        references.extend(
            LISTED
                .captures_iter(list)
                .filter_map(|captures| captures.get(1).map(|name| name.as_str())),
        );
    }

    let allowed: Vec<String> = schemas
        .iter()
        .map(|schema| schema.to_lowercase())
        .chain(known.iter().map(|table| table.to_lowercase()))
        .chain(["public", "main", "temp"].map(str::to_owned))
        .collect();

    for reference in references {
        let parts = parts(reference);

        if parts.len() > 1 && !allowed.contains(&parts[parts.len() - 2].to_lowercase()) {
            return Err(Denial::OtherDatabase(reference.to_owned()));
        }
    }

    Ok(())
}

/// The lists of tables following each FROM of the statement, up to the clause ending them.
fn from_lists(statement: &str) -> Vec<&str> {
    let mut lists = Vec::new();
    let mut searched_from = 0;

    while let Some(from) = FROM.find_at(statement, searched_from) {
        let rest = &statement[from.end()..];
        let end = FROM_LIST_END.find(rest).map_or(rest.len(), |end| end.start());

        lists.push(&rest[..end]);
        searched_from = from.end() + end;

        if end == rest.len() {
            break;
        }
    }

    lists
}

fn holds_on_project(privileges: &TablePrivileges, mut required: impl Iterator<Item = Privilege>) -> bool {
    required.all(|privilege| privileges.allows_on_project(privilege))
}

/// Whether the query holds several statements, once its text values are left out.
fn has_several_statements(sql: &str) -> bool {
    without_text_values(sql)
        .trim_end_matches([';', ' ', '\t', '\r', '\n'])
        .contains(';')
}

/// Empty the text values, whose content is not SQL, only when every engine agrees on where they start and end: otherwise
/// the query is kept whole, so that real SQL is never hidden.
fn without_text_values(sql: &str) -> String {
    if AMBIGUOUS_SYNTAX.is_match(sql) {
        return sql.to_owned();
    }

    TEXT_VALUE.replace_all(sql, "''").into_owned()
}

fn unqualified(name: &str) -> String {
    parts(name).pop().unwrap_or_else(|| name.to_owned())
}

/// The names a qualified name is made of, without their quotes.
fn parts(name: &str) -> Vec<String> {
    NAME_PART
        .captures_iter(name)
        .filter_map(|captures| {
            (1..=4)
                .find_map(|index| captures.get(index))
                .map(|part| part.as_str().to_owned())
        })
        .collect()
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("the pattern is valid")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn access(project: &[Privilege], tables: &[(&str, &[Privilege])]) -> TableAccess {
        TableAccess {
            privileges: TablePrivileges {
                project: project.to_vec(),
                tables: tables
                    .iter()
                    .map(|(table, privileges)| ((*table).to_owned(), privileges.to_vec()))
                    .collect::<HashMap<_, _>>(),
                unrestricted: false,
            },
            user: "alice".to_owned(),
        }
    }

    fn check(sql: &str, project: &[Privilege], tables: &[(&str, &[Privilege])]) -> Result<(), Denial> {
        let known = ["customers", "orders", "products"].map(str::to_owned);

        assert_allowed(sql, &access(project, tables), &known, &["shop"])
    }

    use Privilege::{Alter, Create, Delete, Drop, Index, Insert, Select, Update};

    #[test]
    fn whoever_holds_the_privileges_on_the_whole_project_runs_anything() {
        for sql in [
            "SELECT * FROM customers",
            "SELECT * FROM information_schema.tables",
            "SELECT * FROM otherdb.secret",
            "WITH gone AS (DELETE FROM orders RETURNING *) SELECT * FROM gone",
        ] {
            assert_eq!(check(sql, &[Select, Delete], &[]), Ok(()), "{sql}");
        }

        assert_eq!(
            assert_allowed("CALL anything()", &TableAccess::unrestricted(), &[], &[]),
            Ok(())
        );
    }

    /// The privileges held on single tables, by table.
    type Held<'a> = &'a [(&'a str, &'a [Privilege])];

    #[test]
    fn a_user_runs_what_their_privileges_on_single_tables_allow() {
        let cases: [(&str, Held, &[Privilege]); 16] = [
            ("SELECT * FROM orders", &[("orders", &[Select])], &[]),
            (r#"select * from "public"."Orders""#, &[("orders", &[Select])], &[]),
            ("SELECT * FROM `shop`.`orders`", &[("orders", &[Select])], &[]),
            ("EXPLAIN QUERY PLAN SELECT * FROM orders", &[("orders", &[Select])], &[]),
            (
                "SELECT * FROM orders WHERE status = 'deleted' OR status = 'delete'",
                &[("orders", &[Select])],
                &[],
            ),
            (
                "SELECT REPLACE(status, 'a', 'b') FROM orders",
                &[("orders", &[Select])],
                &[],
            ),
            ("PRAGMA table_info(orders)", &[("orders", &[Select])], &[]),
            ("UPDATE orders SET status = 'paid'", &[("orders", &[Update])], &[]),
            (
                "UPDATE orders SET status = 'paid' WHERE id = 1",
                &[("orders", &[Update, Select])],
                &[],
            ),
            (
                "INSERT INTO orders (total) SELECT price FROM products",
                &[("orders", &[Insert]), ("products", &[Select])],
                &[],
            ),
            ("DELETE FROM orders WHERE id = 1", &[("orders", &[Delete, Select])], &[]),
            (
                "CREATE INDEX orders_total ON orders (total)",
                &[("orders", &[Index])],
                &[],
            ),
            ("ALTER TABLE orders ADD COLUMN note TEXT", &[("orders", &[Alter])], &[]),
            ("DROP TABLE IF EXISTS orders", &[("orders", &[Drop])], &[]),
            ("TRUNCATE TABLE orders", &[("orders", &[Drop])], &[]),
            (
                "CREATE TABLE summary AS SELECT * FROM orders",
                &[("orders", &[Select])],
                &[Create],
            ),
        ];

        for (sql, tables, project) in cases {
            assert_eq!(check(sql, project, tables), Ok(()), "{sql}");
        }
    }

    #[test]
    fn what_the_privileges_on_single_tables_do_not_allow_is_refused() {
        let denied = |privilege: Privilege, table: &str| Denial::Denied {
            privilege,
            user: "alice".to_owned(),
            table: table.to_owned(),
        };
        let cases: [(&str, Held, Denial); 18] = [
            (
                "SELECT * FROM customers",
                &[("orders", &[Select])],
                denied(Select, "customers"),
            ),
            (
                "SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id",
                &[("orders", &[Select])],
                denied(Select, "customers"),
            ),
            (
                "SELECT * FROM orders WHERE note = 'customers'",
                &[("orders", &[Select])],
                denied(Select, "customers"),
            ),
            (
                "UPDATE orders SET total = 1",
                &[("orders", &[Select])],
                denied(Update, "orders"),
            ),
            (
                "UPDATE orders SET total = 1 WHERE id = 2",
                &[("orders", &[Update])],
                denied(Select, "orders"),
            ),
            (
                "INSERT INTO archive VALUES (1)",
                &[("orders", &[Insert])],
                denied(Insert, "archive"),
            ),
            (
                "UPDATE orders JOIN customers ON customers.id = orders.customer_id SET orders.total = 1",
                &[("orders", &[Update, Select]), ("customers", &[Select])],
                Denial::SeveralTargets(Update),
            ),
            (
                "DROP TABLE orders, customers",
                &[("orders", &[Drop])],
                denied(Drop, "customers"),
            ),
            (
                "SELECT * FROM information_schema.tables",
                &[("orders", &[Select])],
                Denial::SystemCatalog,
            ),
            ("SHOW TABLES", &[("orders", &[Select])], Denial::SystemCatalog),
            (
                "SELECT * FROM otherdb.secret",
                &[("orders", &[Select])],
                Denial::OtherDatabase("otherdb.secret".to_owned()),
            ),
            (
                "SELECT * FROM orders, otherdb.secret",
                &[("orders", &[Select])],
                Denial::OtherDatabase("otherdb.secret".to_owned()),
            ),
            (
                "WITH gone AS (DELETE FROM orders RETURNING *) SELECT * FROM gone",
                &[("orders", &[Select, Delete])],
                Denial::NestedWrite,
            ),
            (
                "SELECT * INTO copy FROM orders",
                &[("orders", &[Select])],
                Denial::NestedWrite,
            ),
            (
                "SELECT * FROM orders WHERE id = (SELECT load_file('/etc/passwd'))",
                &[("orders", &[Select])],
                Denial::DynamicSql,
            ),
            ("CALL purge()", &[("orders", &[Select])], Denial::Statement),
            (
                "DROP INDEX orders_total",
                &[("orders", &[Index])],
                Denial::DeniedOnProject {
                    privilege: Index,
                    user: "alice".to_owned(),
                },
            ),
            (
                "CREATE TABLE archive (id INT)",
                &[("orders", &[Select])],
                Denial::DeniedOnProject {
                    privilege: Create,
                    user: "alice".to_owned(),
                },
            ),
        ];

        for (sql, tables, denial) in cases {
            assert_eq!(check(sql, &[], tables), Err(denial), "{sql}");
        }
    }

    #[test]
    fn several_statements_are_refused_to_a_user_holding_privileges_on_single_tables() {
        assert_eq!(
            check("SELECT * FROM orders; DROP TABLE orders", &[], &[("orders", &[Select])]),
            Err(Denial::SeveralStatements)
        );
    }

    #[test]
    fn a_refusal_is_told_in_english_to_the_agent() {
        let denial = Denial::Denied {
            privilege: Delete,
            user: "alice".to_owned(),
            table: "orders".to_owned(),
        };

        assert_eq!(
            denial.english(),
            r#"DELETE command denied to user "alice" for table "orders"."#
        );
    }
}
