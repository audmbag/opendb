//! The automatic anonymisation the page proposes: each column of the source, the transformation of the personal data
//! recognized by its name, and what the page may choose instead.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde_json::json;

use crate::cloning::anonymisation::column::{Category, ColumnInfo, Strategy};
use crate::cloning::anonymisation::faker::{self, FakerMethod, MethodOption};
use crate::cloning::anonymisation::matchers::{self, Sensitivity};
use crate::cloning::anonymisation::remapping::{self, Reference};
use crate::cloning::anonymisation::{HashAlgorithm, Rule, Transformation};
use crate::cloning::schema::DatabaseSchema;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    /// The methods of the columns, shared by the columns of the same type.
    faker_catalogs: BTreeMap<String, Vec<MethodOption>>,
    tables: Vec<ProposedTable>,
}

#[derive(Debug, Serialize)]
struct ProposedTable {
    name: String,
    columns: Vec<ProposedColumn>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProposedColumn {
    name: String,
    #[serde(rename = "type")]
    native: String,
    max_length: Option<u32>,
    #[serde(flatten)]
    transformation: Transformation,
    detected_matcher: Option<DetectedMatcher>,
    options: Vec<Strategy>,
    faker_catalog_key: Option<String>,
    suggested_faker_method: Option<MethodOption>,
    /// The primary key the column references, whose remapping it follows.
    references: Option<KeyReference>,
    /// The column that names the table of the key a polymorphic column references.
    morph_type: Option<String>,
}

#[derive(Debug, Serialize)]
struct KeyReference {
    table: String,
    column: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DetectedMatcher {
    key: String,
    group: String,
    sensitivity: Sensitivity,
    suggested_transformation: Transformation,
}

/// The proposal for each column of the source, in the order of its tables and columns.
pub fn propose(schema: &DatabaseSchema) -> Proposal {
    let mut catalogs: HashMap<String, String> = HashMap::new();
    let mut faker_catalogs = BTreeMap::new();
    let mut tables = Vec::new();

    for table in &schema.tables {
        let mut columns = Vec::new();

        for column in table.stored_columns() {
            let info = ColumnInfo::of(schema, table, column);
            let options = info.strategies();
            let can_fake = options.contains(&Strategy::Fake);
            let detected = matchers::detect(&table.name, &column.name);
            let reference = remapping::reference(schema, &table.name, &column.name);
            let suggested = detected.map(|matcher| fitting(&matcher.transformation, &info));
            let catalog = match can_fake {
                true => faker::catalog(&info),
                false => Vec::new(),
            };
            let catalog_key = (!catalog.is_empty()).then(|| {
                let serialized = json!(catalog).to_string();
                let next = format!("c{}", catalogs.len());

                catalogs
                    .entry(serialized)
                    .or_insert_with(|| {
                        faker_catalogs.insert(next.clone(), catalog);
                        next
                    })
                    .clone()
            });

            columns.push(ProposedColumn {
                name: column.name.clone(),
                native: column.native.clone(),
                max_length: info.max_length(),
                // The keys that number their rows or hold random identifiers are remapped, as opendb did with its
                // integer keys.
                transformation: match info.proposes_remapping() {
                    true => Transformation::Remapping,
                    false => suggested.clone().unwrap_or(Transformation::Keep),
                },
                suggested_faker_method: match &suggested {
                    Some(Transformation::Fake { method, arguments }) => {
                        let mut option = faker::definition(*method, Some(&info));

                        option.faker_arguments = arguments.clone();
                        Some(option)
                    }
                    _ => None,
                },
                detected_matcher: detected.zip(suggested).map(|(matcher, suggested)| DetectedMatcher {
                    key: matcher.key.clone(),
                    group: matcher.group.clone(),
                    sensitivity: matcher.sensitivity,
                    suggested_transformation: suggested,
                }),
                options,
                faker_catalog_key: catalog_key,
                references: match &reference {
                    Some(Reference::Key { table, column }) => Some(KeyReference {
                        table: table.clone(),
                        column: column.clone(),
                    }),
                    _ => None,
                },
                morph_type: match reference {
                    Some(Reference::Morph { type_column }) => Some(type_column),
                    _ => None,
                },
            });
        }

        tables.push(ProposedTable {
            name: table.name.clone(),
            columns,
        });
    }

    Proposal { faker_catalogs, tables }
}

/// The transformation proposed for personal data, if the column takes it; else the nearest one it takes.
fn fitting(transformation: &Transformation, info: &ColumnInfo) -> Transformation {
    match Rule::new(transformation, info) {
        Ok(_) => transformation.clone(),
        Err(_) => fallback(info),
    }
}

/// What hides the value of a column best among what it takes: null, a fixed neutral value, a hash, a fake value, or,
/// for a key, the value itself.
fn fallback(info: &ColumnInfo) -> Transformation {
    let options = info.strategies();
    let candidates = [
        options.contains(&Strategy::Null).then_some(Transformation::Null),
        (info.category() == Category::Uuid && options.contains(&Strategy::Fake)).then(|| Transformation::Fake {
            method: FakerMethod::Uuid,
            arguments: Vec::new(),
        }),
        options
            .contains(&Strategy::Static)
            .then(|| neutral_value(info))
            .flatten()
            .map(|value| Transformation::Static { value }),
        options
            .contains(&Strategy::Hash)
            .then(|| fitting_hash(info))
            .flatten()
            .map(|algorithm| Transformation::Hash { algorithm }),
        options
            .contains(&Strategy::Fake)
            .then(|| faker::catalog(info).into_iter().next())
            .flatten()
            .map(|option| Transformation::Fake {
                method: option.faker_method,
                arguments: option.faker_arguments,
            }),
    ];

    candidates
        .into_iter()
        .flatten()
        .find(|candidate| Rule::new(candidate, info).is_ok())
        .unwrap_or(Transformation::Keep)
}

/// A fixed value that erases the data while staying valid for the column.
fn neutral_value(info: &ColumnInfo) -> Option<serde_json::Value> {
    let redacted = "REDACTED";

    match info.category() {
        Category::Text => Some(json!(match info.max_length() {
            Some(length) if (length as usize) < redacted.len() => "",
            _ => redacted,
        })),
        Category::Integer | Category::Decimal => Some(json!(0)),
        Category::Boolean => Some(json!(false)),
        Category::Json => Some(json!("{}")),
        _ => None,
    }
}

/// The longest hash whose digest fits in the column.
fn fitting_hash(info: &ColumnInfo) -> Option<HashAlgorithm> {
    match info.max_length() {
        None => Some(HashAlgorithm::Sha256),
        Some(length) if length >= 64 => Some(HashAlgorithm::Sha256),
        Some(length) if length >= 40 => Some(HashAlgorithm::Sha1),
        Some(length) if length >= 32 => Some(HashAlgorithm::Md5),
        _ => None,
    }
}
