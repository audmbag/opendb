//! The CREATE TABLE statement SQLite keeps for a table, rewritten with its columns in another order or without some of
//! its foreign keys. Each column keeps its definition word for word, and the table its constraints and options, which
//! SQLite reads from nowhere else: a CHECK, a COLLATE or WITHOUT ROWID would be lost if the statement were written again
//! from the columns.

use crate::designer::DesignError;

/// The words a table constraint starts with, where a column starts with its name.
const CONSTRAINT_KEYWORDS: [&str; 5] = ["constraint", "primary", "unique", "check", "foreign"];

/// A column or a constraint of the table, as written.
struct Item {
    text: String,
    ends_with_line_comment: bool,
}

/// The statement creating the table under `quoted_name`, its columns in `order`, without the foreign keys on any of the
/// lists of columns of `dropped_foreign_keys`.
///
/// # Errors
///
/// When the statement cannot be read, or does not have the columns of `order`.
pub fn rewrite(
    create: &str,
    quoted_name: &str,
    order: &[String],
    dropped_foreign_keys: &[Vec<String>],
) -> Result<String, DesignError> {
    let open = body_start(create)?;
    let (items, end) = split_body(create, open + 1)?;
    let mut columns: Vec<(String, Item)> = Vec::new();
    let mut constraints: Vec<Item> = Vec::new();

    for mut item in items {
        match column_name(&item.text) {
            Some(name) => {
                if dropped_foreign_keys
                    .iter()
                    .any(|columns| columns.len() == 1 && columns[0].eq_ignore_ascii_case(&name))
                {
                    item.text = without_inline_reference(&item.text);
                }

                columns.push((name.to_lowercase(), item));
            }
            None if is_dropped_foreign_key(&item.text, dropped_foreign_keys) => {}
            None => constraints.push(item),
        }
    }

    if order.len() != columns.len() {
        return Err(unreadable());
    }

    let mut ordered = Vec::with_capacity(order.len());

    for name in order {
        let position = columns
            .iter()
            .position(|(column, _)| *column == name.to_lowercase())
            .ok_or_else(unreadable)?;

        ordered.push(columns.remove(position).1);
    }

    let body = ordered
        .iter()
        .chain(constraints.iter())
        .map(|item| {
            if item.ends_with_line_comment {
                format!("{}\n", item.text)
            } else {
                item.text.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(",\n    ");

    Ok(format!(
        "create table {quoted_name} (\n    {body}\n){}",
        &create[end + 1..]
    ))
}

/// The names of the columns of the statement, in their order.
///
/// # Errors
///
/// When the statement cannot be read.
pub fn column_names(create: &str) -> Result<Vec<String>, DesignError> {
    let open = body_start(create)?;
    let (items, _) = split_body(create, open + 1)?;

    Ok(items.iter().filter_map(|item| column_name(&item.text)).collect())
}

/// Whether the constraint is a foreign key on one of the lists of columns.
fn is_dropped_foreign_key(constraint: &str, dropped: &[Vec<String>]) -> bool {
    let lower = constraint.to_lowercase();
    let Some(start) = lower.find("foreign") else {
        return false;
    };
    let rest = &constraint[start..];
    let (Some(open), Some(close)) = (rest.find('('), rest.find(')')) else {
        return false;
    };

    if close < open {
        return false;
    }

    let columns: Vec<String> = rest[open + 1..close]
        .split(',')
        .map(|column| unquote(column.trim()).to_lowercase())
        .collect();

    dropped.iter().any(|dropped| {
        dropped.len() == columns.len() && dropped.iter().zip(&columns).all(|(a, b)| a.to_lowercase() == *b)
    })
}

/// The definition of a column without the foreign key written with it: `REFERENCES` and what follows.
fn without_inline_reference(column: &str) -> String {
    let lower = column.to_lowercase();
    let mut position = 0;

    while position < column.len() {
        if lower[position..].starts_with("references")
            && column[..position].ends_with(|character: char| character.is_whitespace())
        {
            return column[..position].trim_end().to_owned();
        }

        position = skip(column, position);
    }

    column.to_owned()
}

fn unquote(name: &str) -> String {
    let mut characters = name.chars();

    match (characters.next(), name.chars().last()) {
        (Some('"'), Some('"')) | (Some('`'), Some('`')) if name.len() >= 2 => {
            let quote = &name[..1];

            name[1..name.len() - 1].replace(&format!("{quote}{quote}"), quote)
        }
        (Some('['), Some(']')) => name[1..name.len() - 1].to_owned(),
        _ => name.to_owned(),
    }
}

/// Where the list of columns opens: the first parenthesis outside the name of the table.
fn body_start(create: &str) -> Result<usize, DesignError> {
    let mut position = 0;

    while position < create.len() {
        if create.as_bytes()[position] == b'(' {
            return Ok(position);
        }

        position = skip(create, position);
    }

    Err(unreadable())
}

/// The columns and constraints of the table, split on the commas outside parentheses, quotes and comments, and where
/// the list closes.
fn split_body(create: &str, start: usize) -> Result<(Vec<Item>, usize), DesignError> {
    let bytes = create.as_bytes();
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut item_start = start;
    let mut ends_with_line_comment = false;
    let mut position = start;

    while position < create.len() {
        let character = bytes[position];

        if depth == 0 && (character == b',' || character == b')') {
            items.push(Item {
                text: create[item_start..position].trim().to_owned(),
                ends_with_line_comment,
            });

            if character == b')' {
                return Ok((items, position));
            }

            item_start = position + 1;
            ends_with_line_comment = false;
            position += 1;

            continue;
        }

        if character == b'(' {
            depth += 1;
        } else if character == b')' {
            depth = depth.saturating_sub(1);
        }

        if !character.is_ascii_whitespace() {
            ends_with_line_comment = create[position..].starts_with("--");
        }

        position = skip(create, position);
    }

    Err(unreadable())
}

/// The name of the column an item defines, none when the item is a constraint of the table.
fn column_name(item: &str) -> Option<String> {
    let mut position = 0;

    // Comments may come before the name.
    while position < item.len() {
        let rest = &item[position..];

        if rest.starts_with(|character: char| character.is_whitespace())
            || rest.starts_with("--")
            || rest.starts_with("/*")
        {
            position = skip(item, position);
        } else {
            break;
        }
    }

    let rest = &item[position..];
    let first = rest.chars().next()?;

    if matches!(first, '"' | '`' | '\'' | '[') {
        let end = skip(item, position);

        return Some(unquote(&item[position..end]));
    }

    let name: String = rest
        .chars()
        .take_while(|character| !character.is_whitespace() && *character != '(')
        .collect();

    (!CONSTRAINT_KEYWORDS.contains(&name.to_lowercase().as_str())).then_some(name)
}

/// Where the text goes on after the token at the position: past a quoted name or string, a comment, or one character.
fn skip(sql: &str, position: usize) -> usize {
    let rest = &sql[position..];

    if rest.starts_with("--") {
        return rest.find('\n').map_or(sql.len(), |end| position + end);
    }

    if let Some(comment) = rest.strip_prefix("/*") {
        return comment.find("*/").map_or(sql.len(), |end| position + 2 + end + 2);
    }

    let character = rest.chars().next().unwrap_or(' ');

    if character == '[' {
        return rest[1..].find(']').map_or(sql.len(), |end| position + 1 + end + 1);
    }

    if matches!(character, '"' | '`' | '\'') {
        let mut cursor = position + 1;

        // A doubled quote is part of the name or the string.
        while let Some(end) = sql[cursor..].find(character) {
            let end = cursor + end;

            if sql[end + 1..].starts_with(character) {
                cursor = end + 2;
            } else {
                return end + 1;
            }
        }

        return sql.len();
    }

    position + character.len_utf8()
}

fn unreadable() -> DesignError {
    DesignError::refused("tables.errors.column_move_unreadable", serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CREATE: &str = "CREATE TABLE \"orders\" (\n  \"id\" integer primary key autoincrement not null, -- the key\n  \"note\" varchar check (note <> 'a,b'),\n  customer_id integer references customers(id),\n  [total] numeric(10, 2),\n  constraint total_positive check (total > 0),\n  foreign key (\"customer_id\") references \"customers\" (\"id\") on delete cascade\n) WITHOUT ROWID";

    #[test]
    fn the_columns_are_read_in_their_order() {
        assert_eq!(column_names(CREATE).unwrap(), ["id", "note", "customer_id", "total"]);
    }

    #[test]
    fn the_columns_take_another_order_and_keep_everything_else() {
        let order = ["total", "id", "customer_id", "note"].map(str::to_owned);
        let rewritten = rewrite(CREATE, "\"__temp__orders\"", &order, &[]).unwrap();
        let at = |text: &str| rewritten.find(text).unwrap();

        assert!(rewritten.starts_with("create table \"__temp__orders\" (\n    [total] numeric(10, 2),\n"));
        assert!(at("[total]") < at("\"id\" integer") && at("\"id\" integer") < at("customer_id integer"));
        assert!(at("customer_id integer") < at("\"note\" varchar check (note <> 'a,b')"));
        assert!(at("\"note\" varchar") < at("constraint total_positive") && at("constraint") < at("foreign key"));
        assert!(rewritten.ends_with("on delete cascade\n) WITHOUT ROWID"));
    }

    #[test]
    fn a_foreign_key_without_a_name_is_dropped_by_its_columns() {
        let order = ["id", "note", "customer_id", "total"].map(str::to_owned);
        let rewritten = rewrite(CREATE, "t", &order, &[vec!["customer_id".to_owned()]]).unwrap();

        assert!(!rewritten.contains("references"));
        assert!(rewritten.contains("customer_id integer,"));
        assert!(rewritten.contains("constraint total_positive"));
    }

    #[test]
    fn a_column_missing_from_the_order_is_refused() {
        assert!(rewrite(CREATE, "t", &["id".to_owned()], &[]).is_err());
    }
}
