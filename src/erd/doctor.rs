//! The problems visible from the structure of the database, found with every rule of the doctor of Truss, the
//! heuristic ones included: each finding says how sure it is. Only the structure is read, never a row. The page
//! translates the title and the hint of a rule from its code, and falls back on the English message.

use std::collections::{HashMap, HashSet};

use laravel::str::Str;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::SchemaTable;

/// The rule finding a `*_id` column without a constraint, whose finding also names the column it likely references.
pub const IMPLICIT_RELATION: &str = "TRUSS-INT-002";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    fn rank(self) -> u8 {
        match self {
            Self::Error => 3,
            Self::Warning => 2,
            Self::Info => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    High,
    Heuristic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Integrity,
    Index,
    Type,
}

/// The column a `*_id` column without constraint likely references.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Reference {
    pub table: String,
    pub column: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Finding {
    pub code: &'static str,
    pub severity: Severity,
    pub connection: String,
    pub table: String,
    /// A column, or the name of an index or a constraint.
    pub column: Option<String>,
    pub message: String,
    pub hint: String,
    pub suggestion: Option<String>,
    pub confidence: Confidence,
    pub category: Category,
    pub fingerprint: String,
    /// Only for a finding of [`IMPLICIT_RELATION`], null when no single column can be referenced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub references: Option<Option<Reference>>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Summary {
    pub total: usize,
    pub error: usize,
    pub warning: usize,
    pub info: usize,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Report {
    pub summary: Summary,
    pub findings: Vec<Finding>,
}

/// The tables the rules read, with the engine of the database, as `mysql`, `mariadb`, `pgsql` or `sqlite`.
struct Snapshot<'a> {
    tables: &'a [SchemaTable],
    driver: &'a str,
    connection: &'a str,
}

struct Rule {
    code: &'static str,
    category: Category,
    confidence: Confidence,
    severity: Severity,
    check: fn(&Rule, &Snapshot) -> Vec<Finding>,
}

/// The rules in the order of the registry of Truss.
const RULES: [Rule; 17] = [
    rule(
        "TRUSS-INT-001",
        Category::Integrity,
        Confidence::High,
        Severity::Error,
        missing_primary_key,
    ),
    rule(
        "TRUSS-INT-002",
        Category::Integrity,
        Confidence::Heuristic,
        Severity::Warning,
        likely_missing_foreign_key,
    ),
    rule(
        "TRUSS-INT-003",
        Category::Integrity,
        Confidence::High,
        Severity::Error,
        foreign_key_type_mismatch,
    ),
    rule(
        "TRUSS-INT-004",
        Category::Integrity,
        Confidence::High,
        Severity::Warning,
        duplicate_foreign_key,
    ),
    rule(
        "TRUSS-INT-007",
        Category::Integrity,
        Confidence::High,
        Severity::Warning,
        pivot_without_unique_key,
    ),
    rule(
        "TRUSS-INT-008",
        Category::Integrity,
        Confidence::High,
        Severity::Error,
        invalid_referenced_key,
    ),
    rule(
        "TRUSS-INT-009",
        Category::Integrity,
        Confidence::Heuristic,
        Severity::Warning,
        polymorphic_without_index,
    ),
    rule(
        "TRUSS-INT-010",
        Category::Integrity,
        Confidence::High,
        Severity::Error,
        foreign_key_points_at_wrong_table,
    ),
    rule(
        "TRUSS-IDX-001",
        Category::Index,
        Confidence::High,
        Severity::Error,
        foreign_key_without_index,
    ),
    rule(
        "TRUSS-IDX-002",
        Category::Index,
        Confidence::High,
        Severity::Warning,
        duplicate_index,
    ),
    rule(
        "TRUSS-IDX-003",
        Category::Index,
        Confidence::High,
        Severity::Warning,
        redundant_prefix_index,
    ),
    rule(
        "TRUSS-IDX-004",
        Category::Index,
        Confidence::High,
        Severity::Warning,
        index_duplicating_primary_key,
    ),
    rule(
        "TRUSS-IDX-005",
        Category::Index,
        Confidence::Heuristic,
        Severity::Warning,
        unindexed_soft_delete,
    ),
    rule(
        "TRUSS-IDX-006",
        Category::Index,
        Confidence::Heuristic,
        Severity::Warning,
        missing_unique_constraint,
    ),
    rule(
        "TRUSS-TYP-001",
        Category::Type,
        Confidence::Heuristic,
        Severity::Error,
        money_as_float,
    ),
    rule(
        "TRUSS-TYP-002",
        Category::Type,
        Confidence::Heuristic,
        Severity::Warning,
        boolean_as_string,
    ),
    rule(
        "TRUSS-TYP-009",
        Category::Type,
        Confidence::Heuristic,
        Severity::Warning,
        uuid_as_varchar,
    ),
];

const fn rule(
    code: &'static str,
    category: Category,
    confidence: Confidence,
    severity: Severity,
    check: fn(&Rule, &Snapshot) -> Vec<Finding>,
) -> Rule {
    Rule {
        code,
        category,
        confidence,
        severity,
        check,
    }
}

impl Rule {
    fn finding(&self, snapshot: &Snapshot, table: &str, column: Option<&str>, message: String, hint: &str) -> Finding {
        self.finding_with(self.severity, snapshot, table, column, message, hint.to_owned())
    }

    fn finding_with(
        &self,
        severity: Severity,
        snapshot: &Snapshot,
        table: &str,
        column: Option<&str>,
        message: String,
        hint: String,
    ) -> Finding {
        let fingerprint = Sha256::digest(
            [self.code, snapshot.connection, table, column.unwrap_or_default()]
                .join("|")
                .as_bytes(),
        );

        Finding {
            code: self.code,
            severity,
            connection: snapshot.connection.to_owned(),
            table: table.to_owned(),
            column: column.map(str::to_owned),
            message,
            hint,
            suggestion: None,
            confidence: self.confidence,
            category: self.category,
            fingerprint: fingerprint.iter().map(|byte| format!("{byte:02x}")).collect(),
            references: None,
        }
    }
}

/// Every finding of every rule on the tables, the most severe first, then by table and code.
pub fn diagnose(tables: &[SchemaTable], driver: &str, connection: &str) -> Report {
    let snapshot = Snapshot {
        tables,
        driver,
        connection,
    };
    let primary_keys: HashMap<&str, &[String]> = tables
        .iter()
        .map(|table| (table.name.as_str(), table.primary_key.as_slice()))
        .collect();
    let mut findings: Vec<Finding> = RULES
        .iter()
        .flat_map(|rule| (rule.check)(rule, &snapshot))
        .map(|mut finding| {
            if finding.code == IMPLICIT_RELATION {
                finding.references = Some(referenced_column(
                    finding.column.as_deref().unwrap_or_default(),
                    &primary_keys,
                ));
            }

            finding
        })
        .collect();

    findings.sort_by(|a, b| {
        b.severity
            .rank()
            .cmp(&a.severity.rank())
            .then_with(|| a.table.cmp(&b.table))
            .then_with(|| a.code.cmp(b.code))
    });

    let count = |severity: Severity| findings.iter().filter(|finding| finding.severity == severity).count();

    Report {
        summary: Summary {
            total: findings.len(),
            error: count(Severity::Error),
            warning: count(Severity::Warning),
            info: count(Severity::Info),
        },
        findings,
    }
}

/// The table a `*_id` column is named after, plural or singular, with its primary key. Nothing when that key spans
/// several columns: a single column cannot reference it.
fn referenced_column(column: &str, primary_keys: &HashMap<&str, &[String]>) -> Option<Reference> {
    let base = column.strip_suffix("_id").unwrap_or(column);

    [base.plural(), base.to_owned()].into_iter().find_map(|table| {
        let key = primary_keys.get(table.as_str())?;

        Some(match key {
            [column] => Some(Reference {
                table,
                column: column.clone(),
            }),
            _ => None,
        })
    })?
}

fn same_set(a: &[String], b: &[String]) -> bool {
    let mut a = a.to_vec();
    let mut b = b.to_vec();

    a.sort();
    b.sort();

    a == b
}

fn is_subset(part: &[String], whole: &[String]) -> bool {
    part.iter().all(|column| whole.contains(column))
}

fn column_type<'a>(table: &'a SchemaTable, column: &str) -> Option<&'a str> {
    table
        .columns
        .iter()
        .find(|candidate| candidate.name == column)
        .map(|candidate| candidate.kind.as_str())
}

fn column_names(table: &SchemaTable) -> Vec<&str> {
    table.columns.iter().map(|column| column.name.as_str()).collect()
}

// Integrity

fn missing_primary_key(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    snapshot
        .tables
        .iter()
        .filter(|table| table.primary_key.is_empty())
        .map(|table| {
            rule.finding(
                snapshot,
                &table.name,
                None,
                format!("Table \"{}\" has no primary key.", table.name),
                "A primary key uniquely identifies each row. Without one, updates and deletes are unreliable, \
                 replication and many tools struggle, and Eloquent cannot address a model.",
            )
        })
        .collect()
}

fn likely_missing_foreign_key(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let table_names: Vec<&str> = snapshot.tables.iter().map(|table| table.name.as_str()).collect();
    let mut findings = Vec::new();

    for table in snapshot.tables {
        let constrained: HashSet<&str> = table
            .foreign_keys
            .iter()
            .flat_map(|key| key.columns.iter().map(String::as_str))
            .collect();
        let names = column_names(table);

        for column in &table.columns {
            let Some(base) = column.name.strip_suffix("_id") else {
                continue;
            };

            if constrained.contains(column.name.as_str()) || names.contains(&format!("{base}_type").as_str()) {
                continue;
            }

            let Some(target) = matching_table(base, &table_names) else {
                continue;
            };

            findings.push(rule.finding(
                snapshot,
                &table.name,
                Some(&column.name),
                format!(
                    "Column \"{}.{}\" looks like a foreign key to \"{target}\" but has no constraint.",
                    table.name, column.name
                ),
                "A foreign key enforces referential integrity and, on MySQL, indexes the column. If this reference is \
                 intentionally unconstrained (for example across databases), add it to the doctor ignore list.",
            ));
        }
    }

    findings
}

fn matching_table(base: &str, table_names: &[&str]) -> Option<String> {
    if base.is_empty() {
        return None;
    }

    [base.plural(), base.to_owned()]
        .into_iter()
        .find(|candidate| table_names.contains(&candidate.as_str()))
}

fn foreign_key_type_mismatch(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let by_name: HashMap<&str, &SchemaTable> = snapshot
        .tables
        .iter()
        .map(|table| (table.name.as_str(), table))
        .collect();
    let mut findings = Vec::new();

    for table in snapshot.tables {
        for key in &table.foreign_keys {
            let Some(referenced) = by_name.get(key.references_table.as_str()) else {
                continue;
            };

            for (position, column) in key.columns.iter().enumerate() {
                let Some(referenced_column) = key.references_columns.get(position) else {
                    continue;
                };
                let (Some(local), Some(remote)) =
                    (column_type(table, column), column_type(referenced, referenced_column))
                else {
                    continue;
                };

                if local == remote {
                    continue;
                }

                findings.push(rule.finding(
                    snapshot,
                    &table.name,
                    Some(column),
                    format!(
                        "Foreign key \"{}.{column}\" is {local} but references \"{}.{referenced_column}\" which is {remote}.",
                        table.name, key.references_table
                    ),
                    "A foreign key column should have the same type as the key it references, or the constraint can \
                     fail to create and joins are slower. Signed versus unsigned counts as a mismatch.",
                ));
            }
        }
    }

    findings
}

fn duplicate_foreign_key(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let mut findings = Vec::new();

    for table in snapshot.tables {
        let mut seen: HashMap<String, &str> = HashMap::new();
        let mut reported: HashSet<String> = HashSet::new();

        for key in &table.foreign_keys {
            let mut pairs: Vec<String> = key
                .columns
                .iter()
                .enumerate()
                .map(|(position, column)| {
                    format!(
                        "{column}\0{}",
                        key.references_columns.get(position).map_or("", String::as_str)
                    )
                })
                .collect();

            pairs.sort();

            let identity = format!("{}\0\0{}", key.references_table, pairs.join("\0\0"));
            let Some(first) = seen.get(&identity).copied() else {
                seen.insert(identity, &key.name);

                continue;
            };
            let columns = key.columns.join(", ");
            let named = !key.name.is_empty() && !first.is_empty();

            if !named && reported.contains(&identity) {
                continue;
            }

            reported.insert(identity);
            findings.push(rule.finding(
                snapshot,
                &table.name,
                Some(if named { &key.name } else { &columns }),
                if named {
                    format!(
                        "Foreign key \"{}\" duplicates \"{first}\"; both constrain ({columns}) to \"{}\".",
                        key.name, key.references_table
                    )
                } else {
                    format!(
                        "The foreign key on ({columns}) to \"{}\" is declared more than once.",
                        key.references_table
                    )
                },
                "The same constraint declared twice is checked twice on every write and makes schema diffs harder to \
                 read. Drop one.",
            ));
        }
    }

    findings
}

const NON_PAYLOAD: [&str; 4] = ["id", "created_at", "updated_at", "deleted_at"];

fn pivot_without_unique_key(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    snapshot
        .tables
        .iter()
        .filter_map(|table| {
            let pair = pivot_pair(table)?;

            (!has_unique_on_pair(table, &pair)).then(|| {
                rule.finding(
                    snapshot,
                    &table.name,
                    None,
                    format!(
                        "Pivot table \"{}\" has no unique key on ({}, {}), so duplicate pairs are possible.",
                        table.name, pair[0], pair[1]
                    ),
                    "A many-to-many pivot should put a unique constraint, or a composite primary key, on its two \
                     foreign keys, otherwise the same relationship can be stored twice.",
                )
            })
        })
        .collect()
}

fn pivot_pair(table: &SchemaTable) -> Option<Vec<String>> {
    if table.foreign_keys.len() != 2 {
        return None;
    }

    let pair: Vec<String> = table
        .foreign_keys
        .iter()
        .map(|key| match key.columns.as_slice() {
            [column] => Some(column.clone()),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let payload = table
        .columns
        .iter()
        .filter(|column| !pair.contains(&column.name) && !NON_PAYLOAD.contains(&column.name.as_str()))
        .count();
    let looks_like_join_table = if table.primary_key.is_empty() || same_set(&table.primary_key, &pair) {
        payload <= 1
    } else if table.primary_key == ["id"] {
        payload == 0
    } else {
        false
    };

    looks_like_join_table.then_some(pair)
}

fn has_unique_on_pair(table: &SchemaTable, pair: &[String]) -> bool {
    if same_set(&table.primary_key, pair) {
        return true;
    }

    table.indexes.iter().filter(|index| index.unique).any(|index| {
        same_set(&index.columns, pair)
            || (!index.columns.is_empty()
                && is_subset(&index.columns, pair)
                && table
                    .columns
                    .iter()
                    .all(|column| !index.columns.contains(&column.name) || !column.nullable))
    })
}

fn invalid_referenced_key(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let by_name: HashMap<&str, &SchemaTable> = snapshot
        .tables
        .iter()
        .map(|table| (table.name.as_str(), table))
        .collect();
    let mut findings = Vec::new();

    for table in snapshot.tables {
        for key in &table.foreign_keys {
            let Some(referenced) = by_name.get(key.references_table.as_str()) else {
                continue;
            };
            let unique_keys = unique_keys(referenced);

            if unique_keys
                .iter()
                .any(|unique| !unique.is_empty() && same_set(unique, &key.references_columns))
            {
                continue;
            }

            let target = format!("{}.{}", key.references_table, key.references_columns.join(", "));
            let label = if key.name.is_empty() {
                key.columns.join(", ")
            } else {
                key.name.clone()
            };
            let (column, message) = match key.columns.as_slice() {
                [column] => (
                    column.clone(),
                    format!(
                        "Foreign key \"{}.{column}\" references \"{target}\", which is not a primary key or unique.",
                        table.name
                    ),
                ),
                _ => (
                    label.clone(),
                    format!(
                        "Foreign key on ({label}) in \"{}\" references \"{target}\", which is not a primary key or \
                         unique together.",
                        table.name
                    ),
                ),
            };
            let inner = unique_keys
                .iter()
                .find(|unique| !unique.is_empty() && is_subset(unique, &key.references_columns));
            let hint = match inner {
                Some(inner) => {
                    let inner = inner.join(", ");

                    format!(
                        "The referenced columns contain the unique key ({inner}), but a foreign key should reference \
                         exactly a primary key or a unique key. PostgreSQL and MySQL 8.4 refuse such a key, and SQLite \
                         fails writes to the child table. Reference ({inner}) alone, or add a unique index on exactly \
                         these columns."
                    )
                }
                None if snapshot.driver == "sqlite" => "SQLite accepts this key, then fails every write to the child \
                     table with \"foreign key mismatch\" while foreign keys are enforced. Add a unique index on the \
                     referenced columns, or reference the primary key."
                    .to_owned(),
                None => "A foreign key should reference a primary key or a unique key. Otherwise one row can match \
                     several parent rows, and the relationship is not the one-to-many it appears to be."
                    .to_owned(),
            };

            findings.push(rule.finding_with(rule.severity, snapshot, &table.name, Some(&column), message, hint));
        }
    }

    findings
}

fn unique_keys(table: &SchemaTable) -> Vec<Vec<String>> {
    std::iter::once(table.primary_key.clone())
        .chain(
            table
                .indexes
                .iter()
                .filter(|index| index.unique)
                .map(|index| index.columns.clone()),
        )
        .collect()
}

fn polymorphic_without_index(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let mut findings = Vec::new();

    for table in snapshot.tables {
        let names = column_names(table);

        for name in &names {
            let Some(base) = name.strip_suffix("_type") else {
                continue;
            };
            let id_column = format!("{base}_id");

            if !names.contains(&id_column.as_str())
                || table
                    .indexes
                    .iter()
                    .any(|index| index.columns.iter().take(2).eq([*name, id_column.as_str()]))
            {
                continue;
            }

            findings.push(rule.finding(
                snapshot,
                &table.name,
                Some(name),
                format!(
                    "Polymorphic columns \"{name}\" and \"{id_column}\" have no composite index, so morph lookups scan \
                     the table."
                ),
                "Laravel's morphs() adds a composite index over the type and id columns. Without it every polymorphic \
                 relation query does a full table scan.",
            ));
        }
    }

    findings
}

fn foreign_key_points_at_wrong_table(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let table_names: Vec<&str> = snapshot.tables.iter().map(|table| table.name.as_str()).collect();
    let mut findings = Vec::new();

    for table in snapshot.tables {
        let names = column_names(table);

        for key in &table.foreign_keys {
            let [column] = key.columns.as_slice() else {
                continue;
            };
            let Some(base) = column.strip_suffix("_id").filter(|base| !base.is_empty()) else {
                continue;
            };
            let referenced = key.references_table.as_str();

            if names.contains(&format!("{base}_type").as_str()) || referenced.is_empty() {
                continue;
            }

            let Some(named) = table_the_name_names(base, &table_names, referenced) else {
                continue;
            };

            if named == referenced {
                continue;
            }

            findings.push(rule.finding(
                snapshot,
                &table.name,
                Some(column),
                format!(
                    "Foreign key \"{}.{column}\" references \"{referenced}\", but a table named \"{named}\" exists and \
                     is what the column name points to.",
                    table.name
                ),
                "A foreign key validates against the table it references, so this one rejects a valid id unless the \
                 same id also exists in the referenced table, and ON DELETE CASCADE fires when the wrong parent row is \
                 deleted. If the reference is a deliberate alias, add it to the doctor ignore list.",
            ));
        }
    }

    findings
}

/// The single table the name of the column points to: named after it, plural or singular, or ending with it after
/// the same prefix as the referenced table. None when several tables fit.
fn table_the_name_names<'a>(base: &str, table_names: &[&'a str], referenced: &str) -> Option<&'a str> {
    let plural = base.plural();
    let candidates: Vec<&str> = if plural == base {
        vec![base]
    } else {
        vec![plural.as_str(), base]
    };

    for candidate in candidates {
        let matches: Vec<&str> = table_names
            .iter()
            .copied()
            .filter(|name| {
                *name == candidate
                    || name
                        .strip_suffix(candidate)
                        .filter(|prefix| prefix.ends_with('_'))
                        .is_some_and(|prefix| referenced.starts_with(prefix))
            })
            .collect();

        match matches.as_slice() {
            [single] => return Some(single),
            [] => {}
            _ => return None,
        }
    }

    None
}

// Indexes

fn foreign_key_without_index(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let auto_indexed = matches!(snapshot.driver, "mysql" | "mariadb");
    let severity = if auto_indexed { Severity::Info } else { Severity::Error };
    let mut findings = Vec::new();

    for table in snapshot.tables {
        for key in &table.foreign_keys {
            let leads = |columns: &[String]| {
                columns.len() >= key.columns.len() && columns[..key.columns.len()] == key.columns[..]
            };

            if leads(&table.primary_key) || table.indexes.iter().any(|index| leads(&index.columns)) {
                continue;
            }

            let label = key.columns.join(", ");

            findings.push(rule.finding_with(
                severity,
                snapshot,
                &table.name,
                Some(&label),
                format!(
                    "Foreign key column \"{}.{label}\" has no index, so joins and cascades scan the table.",
                    table.name
                ),
                if auto_indexed {
                    "MySQL usually indexes foreign keys automatically, so an unindexed one is unexpected; add an index \
                     to be safe."
                } else {
                    "This engine does not index foreign keys automatically. Add an index on the column so lookups and \
                     cascades stay fast."
                }
                .to_owned(),
            ));
        }
    }

    findings
}

fn duplicate_index(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let mut findings = Vec::new();

    for table in snapshot.tables {
        let mut seen: HashMap<String, &str> = HashMap::new();

        for index in &table.indexes {
            let key = index.columns.join(",");

            if let Some(first) = seen.get(&key) {
                findings.push(rule.finding(
                    snapshot,
                    &table.name,
                    Some(&index.name),
                    format!(
                        "Index \"{}\" duplicates \"{first}\"; both cover ({}).",
                        index.name,
                        index.columns.join(", ")
                    ),
                    "Two indexes over the same columns cost writes and storage for no gain. Drop one.",
                ));

                continue;
            }

            seen.insert(key, &index.name);
        }
    }

    findings
}

fn redundant_prefix_index(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let mut findings = Vec::new();

    for table in snapshot.tables {
        for index in table.indexes.iter().filter(|index| !index.unique) {
            let count = index.columns.len();
            let Some(covering) = table.indexes.iter().find(|other| {
                other.name != index.name && other.columns.len() > count && other.columns[..count] == index.columns[..]
            }) else {
                continue;
            };

            findings.push(rule.finding(
                snapshot,
                &table.name,
                Some(&index.name),
                format!(
                    "Index \"{}\" on ({}) is a left prefix of \"{}\" on ({}), so it is redundant.",
                    index.name,
                    index.columns.join(", "),
                    covering.name,
                    covering.columns.join(", ")
                ),
                "A composite index already serves queries on its leading columns, so the shorter index can be dropped.",
            ));
        }
    }

    findings
}

fn index_duplicating_primary_key(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let mut findings = Vec::new();

    for table in snapshot.tables.iter().filter(|table| !table.primary_key.is_empty()) {
        for index in table.indexes.iter().filter(|index| index.columns == table.primary_key) {
            findings.push(rule.finding(
                snapshot,
                &table.name,
                Some(&index.name),
                format!(
                    "Index \"{}\" duplicates the primary key ({}), which is already a unique index.",
                    index.name,
                    table.primary_key.join(", ")
                ),
                "The primary key is indexed already, so a second index over the same columns is redundant. Drop it.",
            ));
        }
    }

    findings
}

fn unindexed_soft_delete(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    snapshot
        .tables
        .iter()
        .filter(|table| {
            column_names(table).contains(&"deleted_at")
                && !table
                    .indexes
                    .iter()
                    .any(|index| index.columns.iter().any(|column| column == "deleted_at"))
        })
        .map(|table| {
            rule.finding(
                snapshot,
                &table.name,
                Some("deleted_at"),
                format!(
                    "Soft-delete column \"{}.deleted_at\" is not indexed, so every query filters an unindexed column.",
                    table.name
                ),
                "Soft-deleted models add \"where deleted_at is null\" to every query. Indexing deleted_at, often as \
                 part of a composite index, keeps those scans cheap. Ignore this on small tables.",
            )
        })
        .collect()
}

const IDENTIFIERS: [&str; 4] = ["email", "slug", "uuid", "token"];

fn missing_unique_constraint(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let mut findings = Vec::new();

    for table in snapshot.tables {
        let unique_columns: HashSet<&str> = table
            .indexes
            .iter()
            .filter(|index| index.unique)
            .flat_map(|index| index.columns.iter().map(String::as_str))
            .collect();

        for column in &table.columns {
            if !IDENTIFIERS.contains(&column.name.to_lowercase().as_str())
                || unique_columns.contains(column.name.as_str())
                || table.primary_key == [column.name.clone()]
            {
                continue;
            }

            findings.push(rule.finding(
                snapshot,
                &table.name,
                Some(&column.name),
                format!(
                    "Column \"{}.{}\" looks like a unique identifier but has no unique constraint.",
                    table.name, column.name
                ),
                "Columns like email, slug, uuid, and token are usually unique. A unique index prevents duplicates and \
                 speeds lookups. Add one, or ignore this if duplicates are intended.",
            ));
        }
    }

    findings
}

// Types

const MONEY_TERMS: [&str; 9] = [
    "price", "cost", "amount", "total", "balance", "salary", "fee", "tax", "discount",
];

fn money_as_float(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let mut findings = Vec::new();

    for table in snapshot.tables {
        for column in &table.columns {
            let kind = column.kind.to_lowercase();
            let name = column.name.to_lowercase();

            if !["float", "double", "real"].iter().any(|word| kind.contains(word))
                || !MONEY_TERMS.iter().any(|term| name.contains(term))
            {
                continue;
            }

            findings.push(rule.finding(
                snapshot,
                &table.name,
                Some(&column.name),
                format!(
                    "Column \"{}.{}\" holds money-looking values as {}, which cannot represent money exactly.",
                    table.name, column.name, column.kind
                ),
                "Store money as decimal, or as an integer number of cents. Float and double introduce rounding errors \
                 that corrupt totals. Ignore this if the column is not actually money.",
            ));
        }
    }

    findings
}

fn boolean_as_string(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let mut findings = Vec::new();

    for table in snapshot.tables {
        for column in &table.columns {
            let name = column.name.to_lowercase();
            let kind = column.kind.to_lowercase();

            if !(name.starts_with("is_") || name.starts_with("has_"))
                || !(kind.contains("char") || kind.contains("text"))
            {
                continue;
            }

            findings.push(rule.finding(
                snapshot,
                &table.name,
                Some(&column.name),
                format!(
                    "Column \"{}.{}\" reads as a yes/no flag but is stored as {}.",
                    table.name, column.name, column.kind
                ),
                "A boolean-looking column is clearer and smaller as a boolean (tinyint(1) on MySQL). Ignore this if \
                 it genuinely holds more than two values.",
            ));
        }
    }

    findings
}

fn uuid_as_varchar(rule: &Rule, snapshot: &Snapshot) -> Vec<Finding> {
    let varchar = match snapshot.driver {
        "mysql" | "mariadb" => "varchar",
        "pgsql" => "character varying",
        _ => return Vec::new(),
    };
    let mut findings = Vec::new();

    for table in snapshot.tables {
        let foreign_columns: HashSet<String> = table
            .foreign_keys
            .iter()
            .flat_map(|key| key.columns.iter().map(|column| column.to_lowercase()))
            .collect();

        for column in &table.columns {
            let name = column.name.to_lowercase();
            let Some((kind, length)) = [("uuid", 36), ("ulid", 26)].into_iter().find(|(kind, _)| {
                name == *kind || (name.ends_with(&format!("_{kind}")) && foreign_columns.contains(&name))
            }) else {
                continue;
            };
            let Some(width) = column
                .kind
                .to_lowercase()
                .strip_prefix(varchar)
                .and_then(|rest| rest.strip_prefix('('))
                .and_then(|rest| rest.strip_suffix(')'))
                .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|digits| digits.parse::<u64>().ok())
            else {
                continue;
            };

            if width <= length {
                continue;
            }

            let label = kind.to_uppercase();
            let target = match (kind, snapshot.driver) {
                ("ulid", _) => "char(26)",
                (_, "pgsql") => "the native uuid type",
                (_, "mariadb") => "the native uuid type (MariaDB 10.7 and later), or char(36)",
                _ => "char(36)",
            };

            findings.push(rule.finding_with(
                rule.severity,
                snapshot,
                &table.name,
                Some(&column.name),
                format!(
                    "Column \"{}.{}\" reads as a {label} but is stored as {}.",
                    table.name, column.name, column.kind
                ),
                format!(
                    "A {label} has a fixed length of {length}, and the extra width costs index space on a column that \
                     is usually indexed. Use {target}. Ignore this if the column holds something else."
                ),
            ));
        }
    }

    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::erd::{SchemaColumn, SchemaForeignKey, SchemaIndex};

    fn column(name: &str, kind: &str) -> SchemaColumn {
        SchemaColumn {
            name: name.to_owned(),
            kind: kind.to_owned(),
            nullable: false,
            default: None,
            annotation: None,
        }
    }

    fn foreign_key(column: &str, table: &str) -> SchemaForeignKey {
        SchemaForeignKey {
            name: format!("{column}_foreign"),
            columns: vec![column.to_owned()],
            references_table: table.to_owned(),
            references_columns: vec!["id".to_owned()],
            on_update: "no action".to_owned(),
            on_delete: "no action".to_owned(),
        }
    }

    fn index(name: &str, columns: &[&str], unique: bool) -> SchemaIndex {
        SchemaIndex {
            name: name.to_owned(),
            columns: columns.iter().map(|column| (*column).to_owned()).collect(),
            unique,
        }
    }

    fn shop() -> Vec<SchemaTable> {
        vec![
            SchemaTable {
                name: "categories".to_owned(),
                columns: vec![column("id", "integer"), column("slug", "varchar(255)")],
                primary_key: vec!["id".to_owned()],
                indexes: vec![index("categories_slug_index", &["slug"], false)],
                foreign_keys: Vec::new(),
                annotation: None,
            },
            SchemaTable {
                name: "logs".to_owned(),
                columns: vec![column("message", "text"), column("is_read", "varchar(3)")],
                primary_key: Vec::new(),
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
                annotation: None,
            },
            SchemaTable {
                name: "products".to_owned(),
                columns: vec![
                    column("id", "bigint"),
                    column("category_id", "integer"),
                    column("price", "double"),
                    column("deleted_at", "datetime"),
                ],
                primary_key: vec!["id".to_owned()],
                indexes: vec![
                    index("products_id_index", &["id"], false),
                    index("a", &["price"], false),
                    index("b", &["price"], false),
                ],
                foreign_keys: Vec::new(),
                annotation: None,
            },
            SchemaTable {
                name: "reviews".to_owned(),
                columns: vec![column("id", "integer"), column("product_id", "integer")],
                primary_key: vec!["id".to_owned()],
                indexes: Vec::new(),
                foreign_keys: vec![foreign_key("product_id", "products")],
                annotation: None,
            },
        ]
    }

    fn codes(report: &Report, table: &str) -> Vec<(&'static str, Option<String>)> {
        report
            .findings
            .iter()
            .filter(|finding| finding.table == table)
            .map(|finding| (finding.code, finding.column.clone()))
            .collect()
    }

    #[test]
    fn the_doctor_finds_the_problems_of_the_structure() {
        let report = diagnose(&shop(), "pgsql", "shop");

        assert_eq!(
            codes(&report, "categories"),
            [("TRUSS-IDX-006", Some("slug".to_owned()))]
        );
        assert_eq!(
            codes(&report, "logs"),
            [("TRUSS-INT-001", None), ("TRUSS-TYP-002", Some("is_read".to_owned()))]
        );
        assert_eq!(
            codes(&report, "products"),
            [
                ("TRUSS-TYP-001", Some("price".to_owned())),
                ("TRUSS-IDX-002", Some("b".to_owned())),
                ("TRUSS-IDX-004", Some("products_id_index".to_owned())),
                ("TRUSS-IDX-005", Some("deleted_at".to_owned())),
                ("TRUSS-INT-002", Some("category_id".to_owned())),
            ]
        );
        assert_eq!(
            codes(&report, "reviews"),
            [
                ("TRUSS-IDX-001", Some("product_id".to_owned())),
                ("TRUSS-INT-003", Some("product_id".to_owned())),
            ]
        );
        assert_eq!(
            report.summary,
            Summary {
                total: 10,
                error: 4,
                warning: 6,
                info: 0
            }
        );

        let implicit = report
            .findings
            .iter()
            .find(|finding| finding.code == IMPLICIT_RELATION)
            .unwrap();

        assert_eq!(
            implicit.references,
            Some(Some(Reference {
                table: "categories".to_owned(),
                column: "id".to_owned()
            }))
        );
        assert_eq!(report.findings[0].severity, Severity::Error);
        assert_eq!(report.findings[0].fingerprint.len(), 64);
    }

    #[test]
    fn mysql_indexes_its_foreign_keys_itself() {
        let report = diagnose(&shop(), "mysql", "shop");
        let unindexed = report
            .findings
            .iter()
            .find(|finding| finding.code == "TRUSS-IDX-001")
            .unwrap();

        assert_eq!(unindexed.severity, Severity::Info);
    }

    #[test]
    fn a_foreign_key_named_after_another_table_is_found() {
        let mut tables = shop();

        tables[3].columns.push(column("category_id", "integer"));
        tables[3].foreign_keys.push(foreign_key("category_id", "products"));

        let report = diagnose(&tables, "sqlite", "shop");

        assert!(report.findings.iter().any(|finding| finding.code == "TRUSS-INT-010"
            && finding.column.as_deref() == Some("category_id")
            && finding.message.contains("\"categories\"")));
    }
}
