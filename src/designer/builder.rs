//! The phases that give a table the structure of a design, written by the schema builder of Laravel Rust for the
//! engine. Each phase is written only once the previous ones have run: SQLite rebuilds a table to change it, from its
//! structure as it is when the phase runs.

use laravel::db::AnyConnection;
use laravel::db::Driver as Engine;
use laravel::db::schema::{Blueprint, Change, Schema};

use crate::cloning::connection::quote;
use crate::cloning::schema::Family;
use crate::designer::runner::Target;
use crate::designer::{ColumnDesign, DesignError, ForeignKeyDesign, IndexDesign, TableDesign, catalog, positioner};

/// A step of a change of structure.
#[derive(Clone, Debug)]
pub enum Phase {
    Create(TableDesign),
    /// Drop the keys, indexes and columns the design leaves out, and rename the columns it renames.
    Drop(Drops),
    /// Add the new columns, indexes and keys, and write the changed columns again.
    Add {
        table: String,
        design: TableDesign,
        primary_key_changed: bool,
    },
    /// Move columns of a MySQL table, the fewest it can.
    MysqlMoves {
        table: String,
        moves: Vec<MysqlMove>,
    },
    /// Create a SQLite table again from its own definition, its columns in another order or without some of its
    /// foreign keys.
    SqliteRebuild {
        table: String,
        order: Option<Vec<String>>,
        dropped_foreign_keys: Vec<Vec<String>>,
    },
    Rename {
        from: String,
        to: String,
    },
    Statements(Vec<String>),
}

#[derive(Clone, Debug, Default)]
pub struct Drops {
    pub table: String,
    pub columns: Vec<String>,
    pub renames: Vec<(String, String)>,
    pub indexes: Vec<IndexDesign>,
    pub foreign_keys: Vec<ForeignKeyDesign>,
    pub primary_key: bool,
    /// The name PostgreSQL gives the primary key dropped: its grammar names it after the table, the database may have
    /// named it otherwise.
    pub postgres_primary_key: Option<String>,
}

impl Drops {
    fn is_empty(&self) -> bool {
        self.columns.is_empty()
            && self.renames.is_empty()
            && self.indexes.is_empty()
            && self.foreign_keys.is_empty()
            && !self.primary_key
    }
}

/// A move of a MySQL column: from the definition MySQL gives of it when it is left as it was, or from the design.
#[derive(Clone, Debug)]
pub enum MysqlMove {
    Definition {
        column: String,
        definition: String,
        after: Option<String>,
    },
    Design {
        column: ColumnDesign,
        after: Option<String>,
    },
}

pub fn create(design: &TableDesign) -> Vec<Phase> {
    vec![Phase::Create(design.clone())]
}

/// The phases turning `current`, the table as the database describes it, into `design`, the table as the user wants
/// it.
///
/// # Errors
///
/// When the order of the columns changes on PostgreSQL, which cannot change it, or MySQL's definition of the table
/// cannot be read.
pub async fn alter(
    connection: &AnyConnection,
    current: &TableDesign,
    design: &TableDesign,
) -> Result<Vec<Phase>, DesignError> {
    let table = current.name.clone();
    let engine = connection.driver();
    let kept: Vec<&str> = design
        .columns
        .iter()
        .filter_map(|column| column.original.as_deref())
        .collect();
    let dropped: Vec<String> = current
        .columns
        .iter()
        .map(|column| column.name.clone())
        .filter(|name| !kept.contains(&name.as_str()))
        .collect();
    let renames: Vec<(String, String)> = design
        .columns
        .iter()
        .filter_map(|column| {
            column
                .original
                .as_ref()
                .filter(|original| **original != column.name)
                .map(|original| (original.clone(), column.name.clone()))
        })
        .collect();
    let renamed = |name: &String| {
        renames
            .iter()
            .find(|(from, _)| from == name)
            .map_or_else(|| name.clone(), |(_, to)| to.clone())
    };
    let touches_dropped = |columns: &[String]| columns.iter().any(|column| dropped.contains(column));

    let kept_indexes: Vec<&str> = design
        .indexes
        .iter()
        .filter_map(|index| index.original.as_deref())
        .collect();
    let dropped_indexes: Vec<IndexDesign> = current
        .indexes
        .iter()
        .filter(|index| {
            !index
                .original
                .as_deref()
                .is_some_and(|original| kept_indexes.contains(&original))
                || touches_dropped(&index.columns)
        })
        .cloned()
        .collect();
    let kept_foreign_keys: Vec<&str> = design
        .foreign_keys
        .iter()
        .filter_map(|foreign_key| foreign_key.original.as_deref())
        .collect();
    let dropped_foreign_keys: Vec<ForeignKeyDesign> = current
        .foreign_keys
        .iter()
        .filter(|foreign_key| {
            !foreign_key
                .original
                .as_deref()
                .is_some_and(|original| kept_foreign_keys.contains(&original))
                || touches_dropped(&foreign_key.columns)
        })
        .cloned()
        .collect();

    let current_primary_key: Vec<String> = current.primary_key.iter().map(renamed).collect();
    let primary_key_changed = current_primary_key != design.primary_key;
    let drops_primary_key = primary_key_changed && !current.primary_key.is_empty();
    let postgres_primary_key = (drops_primary_key && engine == Engine::Postgres)
        .then(|| current.primary_key_name.clone())
        .flatten();

    let mut phases = Vec::new();

    // SQLite drops a foreign key by rebuilding the table, which the schema builder only finds by its name: the keys
    // SQLite keeps rarely have one.
    let foreign_keys_of_drops = if engine == Engine::Sqlite && !dropped_foreign_keys.is_empty() {
        phases.push(Phase::SqliteRebuild {
            table: table.clone(),
            order: None,
            dropped_foreign_keys: dropped_foreign_keys
                .iter()
                .map(|foreign_key| foreign_key.columns.clone())
                .collect(),
        });

        Vec::new()
    } else {
        dropped_foreign_keys
    };

    let drops = Drops {
        table: table.clone(),
        columns: dropped.clone(),
        renames: renames.clone(),
        indexes: dropped_indexes,
        foreign_keys: foreign_keys_of_drops,
        primary_key: drops_primary_key && postgres_primary_key.is_none(),
        postgres_primary_key,
    };

    if !drops.is_empty() || drops.postgres_primary_key.is_some() {
        phases.push(Phase::Drop(drops));
    }

    phases.push(Phase::Add {
        table: table.clone(),
        design: design.clone(),
        primary_key_changed,
    });

    // The columns kept stay where they are and the new ones come last, unless the design puts them elsewhere.
    let natural: Vec<String> = current
        .columns
        .iter()
        .map(|column| column.name.clone())
        .filter(|name| !dropped.contains(name))
        .map(|name| renamed(&name))
        .chain(
            design
                .columns
                .iter()
                .filter(|column| column.original.is_none())
                .map(|column| column.name.clone()),
        )
        .collect();
    let order: Vec<String> = design.columns.iter().map(|column| column.name.clone()).collect();

    if natural != order {
        phases.push(reorder(connection, &table, design, &natural, order).await?);
    }

    if design.name != table {
        phases.push(Phase::Rename {
            from: table,
            to: design.name.clone(),
        });
    }

    Ok(phases)
}

/// The phase putting the columns in the order of the design, once they are all added, changed and renamed. MySQL
/// moves the fewest columns it can, each from the definition it has once changed: the one MySQL gives of the columns
/// left as they were, read before anything changes, and the design for the others.
async fn reorder(
    connection: &AnyConnection,
    table: &str,
    design: &TableDesign,
    natural: &[String],
    order: Vec<String>,
) -> Result<Phase, DesignError> {
    match connection.driver() {
        Engine::Postgres => Err(DesignError::refused(
            "tables.errors.column_move_unsupported",
            serde_json::json!({}),
        )),
        Engine::Sqlite => Ok(Phase::SqliteRebuild {
            table: table.to_owned(),
            order: Some(order),
            dropped_foreign_keys: Vec::new(),
        }),
        Engine::MySql | Engine::MariaDb => {
            let definitions = positioner::mysql_definitions(&mut Target::Connection(connection), table)
                .await
                .map_err(|error| DesignError::of_statement("", &error))?;
            let moves = positioner::moves(natural, &order)
                .into_iter()
                .filter_map(|(column, after)| {
                    let design = design.column(&column)?;

                    Some(match design.original.as_ref() {
                        Some(original) if !design.changed && definitions.contains_key(original) => {
                            MysqlMove::Definition {
                                column,
                                definition: definitions[original].clone(),
                                after,
                            }
                        }
                        _ => MysqlMove::Design {
                            column: design.clone(),
                            after,
                        },
                    })
                })
                .collect();

            Ok(Phase::MysqlMoves {
                table: table.to_owned(),
                moves,
            })
        }
    }
}

/// The change of the schema builder a phase makes, none for the phases written by hand.
pub fn change<'a>(schema: Schema<'a>, phase: &Phase) -> Option<Change<'a>> {
    match phase {
        Phase::Create(design) => Some(schema.create(design.name.clone(), |table| create_blueprint(table, design))),
        Phase::Drop(drops) if !drops.is_empty() => Some(schema.alter(drops.table.clone(), |table| {
            drop_blueprint(table, drops);
        })),
        Phase::Add {
            table,
            design,
            primary_key_changed,
        } => Some(schema.alter(table.clone(), |table| {
            add_blueprint(table, design, *primary_key_changed);
        })),
        Phase::Rename { from, to } => Some(schema.rename(from.clone(), to.clone())),
        _ => None,
    }
}

/// The statements of a phase, written for MySQL, MariaDB or PostgreSQL without running them.
///
/// # Errors
///
/// When the schema builder cannot write the change, or a SQLite rebuild is asked of another engine.
pub async fn compile(target: &mut Target<'_, '_>, phase: &Phase) -> laravel::Result<Vec<String>> {
    let family = match target.engine() {
        Engine::Postgres => Family::Postgres,
        Engine::Sqlite => Family::Sqlite,
        _ => Family::Mysql,
    };

    match phase {
        Phase::Statements(statements) => Ok(statements.clone()),
        Phase::SqliteRebuild { table, .. } => {
            Err(laravel::Error::msg(format!("only SQLite rebuilds the table {table}")))
        }
        Phase::MysqlMoves { table, moves } => {
            let mut statements = Vec::new();

            for step in moves {
                match step {
                    MysqlMove::Definition {
                        column,
                        definition,
                        after,
                    } => statements.push(positioner::mysql_move(table, column, definition, after.as_deref())),
                    MysqlMove::Design { column, after } => {
                        let change = target.schema().alter(table.clone(), |blueprint| {
                            let definition = catalog::define(blueprint, column).change();

                            match after {
                                Some(after) => definition.after(after.clone()),
                                None => definition.first(),
                            };
                        });

                        statements.extend(change.to_sql()?);
                    }
                }
            }

            Ok(statements)
        }
        Phase::Drop(drops) => {
            let mut statements = Vec::new();

            // PostgreSQL's grammar names the key after the table: the database may have given it another name.
            if let Some(name) = &drops.postgres_primary_key {
                statements.push(format!(
                    "alter table {} drop constraint {}",
                    quote(family, &drops.table),
                    quote(family, name)
                ));
            }

            if let Some(change) = change(target.schema(), phase) {
                statements.extend(change.to_sql()?);
            }

            Ok(statements)
        }
        phase => match change(target.schema(), phase) {
            Some(change) => change.to_sql(),
            None => Ok(Vec::new()),
        },
    }
}

fn create_blueprint(table: &mut Blueprint, design: &TableDesign) {
    for column in &design.columns {
        catalog::define(table, column);
    }

    if !design.primary_key.is_empty() && !design.primary_key_is_auto_increment() {
        table.primary(design.primary_key.clone());
    }

    add_indexes(table, design.indexes.iter());
    add_foreign_keys(table, design.foreign_keys.iter());
}

fn drop_blueprint(table: &mut Blueprint, drops: &Drops) {
    for foreign_key in &drops.foreign_keys {
        match &foreign_key.name {
            Some(name) => table.drop_foreign(name.clone()),
            None => table.drop_foreign(foreign_key.columns.clone()),
        }
    }

    for index in &drops.indexes {
        let name = index.name.clone().unwrap_or_default();

        if index.unique {
            table.drop_unique(name);
        } else {
            table.drop_index(name);
        }
    }

    if drops.primary_key {
        table.drop_primary();
    }

    if !drops.columns.is_empty() {
        table.drop_column(drops.columns.clone());
    }

    for (from, to) in &drops.renames {
        table.rename_column(from.clone(), to.clone());
    }
}

fn add_blueprint(table: &mut Blueprint, design: &TableDesign, primary_key_changed: bool) {
    for column in &design.columns {
        if column.original.is_none() {
            catalog::define(table, column);
        } else if column.changed {
            catalog::define(table, column).change();
        }
    }

    if primary_key_changed && !design.primary_key.is_empty() && !design.primary_key_is_auto_increment() {
        table.primary(design.primary_key.clone());
    }

    add_indexes(table, design.indexes.iter().filter(|index| index.original.is_none()));
    add_foreign_keys(
        table,
        design
            .foreign_keys
            .iter()
            .filter(|foreign_key| foreign_key.original.is_none()),
    );
}

fn add_indexes<'a>(table: &mut Blueprint, indexes: impl Iterator<Item = &'a IndexDesign>) {
    for index in indexes {
        let definition = if index.unique {
            table.unique(index.columns.clone())
        } else {
            table.index(index.columns.clone())
        };

        if let Some(name) = index.name.as_ref().filter(|name| !name.is_empty()) {
            definition.name(name.clone());
        }
    }
}

fn add_foreign_keys<'a>(table: &mut Blueprint, foreign_keys: impl Iterator<Item = &'a ForeignKeyDesign>) {
    for foreign_key in foreign_keys {
        let definition = table.foreign(foreign_key.columns.clone()).references(
            foreign_key.references_table.clone(),
            foreign_key.references_columns.clone(),
        );

        if let Some(name) = foreign_key.name.as_ref().filter(|name| !name.is_empty()) {
            definition.name(name.clone());
        }

        if let Some(action) = super::reader::referential_action(foreign_key.on_delete.as_deref()) {
            definition.on_delete(action);
        }

        if let Some(action) = super::reader::referential_action(foreign_key.on_update.as_deref()) {
            definition.on_update(action);
        }
    }
}
