//! The triggers of a schema, written for an engine of another family. Each engine writes them in its own language: a
//! trigger is read into what the three share, then written in the target's. They share a trigger for each row, run
//! before or after its insert, update or delete, under a condition, that gives values to the new row, writes into
//! tables, or refuses the change with a message. Anything else, such as a variable, a loop or a trigger for a whole
//! statement, is refused rather than guessed.

use crate::cloning::connection::quote;
use crate::cloning::ddl::literal;
use crate::cloning::expression::{self, NotPortable, Spanned, Token, Translator};
use crate::cloning::schema::{Family, TriggerSchema};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Timing {
    Before,
    After,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Insert,
    Update,
    Delete,
}

impl Event {
    fn word(self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }
}

/// What a trigger does, its expressions in the source's SQL.
#[derive(Debug, PartialEq)]
enum Action {
    /// A value given to a column of the new row before it is written.
    Set {
        column: String,
        value: String,
    },
    Write(Write),
    /// The change refused with a message, when the condition holds.
    Refuse {
        condition: Option<String>,
        message: String,
    },
}

#[derive(Debug, PartialEq)]
enum Write {
    Insert {
        table: String,
        columns: Vec<String>,
        /// The values of each row, or the query that gives the rows.
        rows: Vec<String>,
        query: Option<String>,
    },
    Update {
        table: String,
        assignments: Vec<(String, String)>,
        condition: Option<String>,
    },
    Delete {
        table: String,
        condition: Option<String>,
    },
}

#[derive(Debug, PartialEq)]
struct Definition {
    timing: Timing,
    events: Vec<Event>,
    /// The columns whose update runs it; none for any.
    columns: Vec<String>,
    condition: Option<String>,
    actions: Vec<Action>,
}

/// A trigger written for the target: its name and the statements that make it.
#[derive(Debug, PartialEq)]
pub struct Translated {
    pub name: String,
    pub statements: Vec<String>,
}

/// The trigger written in the target's language: one trigger for each of its events where the target runs a trigger
/// for one event only.
pub fn translate(trigger: &TriggerSchema, source: Family, target: Family) -> Result<Vec<Translated>, NotPortable> {
    let definition = match source {
        Family::Mysql => read_mysql(trigger.statements.first().ok_or(NotPortable)?),
        Family::Postgres => read_postgres(&trigger.statements),
        Family::Sqlite => read_sqlite(trigger.statements.first().ok_or(NotPortable)?),
    }?;
    let sets = definition
        .actions
        .iter()
        .any(|action| matches!(action, Action::Set { .. }));

    // Only a trigger run before the row is written gives it values, and a deleted row has none to take.
    if sets && (definition.timing == Timing::After || definition.events.contains(&Event::Delete)) {
        return Err(NotPortable);
    }

    let writer = Writer {
        translator: Translator::new(source, target).in_trigger(),
        source,
        target,
    };

    match target {
        Family::Mysql => writer.mysql(&definition, &trigger.name, &trigger.table),
        Family::Postgres => writer.postgres(&definition, &trigger.name, &trigger.table),
        Family::Sqlite => writer.sqlite(&definition, &trigger.name, &trigger.table),
    }
}

/// The tokens of a statement, read one after the other.
struct Reader<'a> {
    sql: &'a str,
    tokens: &'a [Spanned],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(sql: &'a str, tokens: &'a [Spanned]) -> Self {
        Self {
            sql,
            tokens,
            position: 0,
        }
    }

    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.position).map(|spanned| &spanned.token)
    }

    fn is_done(&self) -> bool {
        self.position >= self.tokens.len()
    }

    /// Whether the next token is the keyword, taken if it is.
    fn take(&mut self, keyword: &str) -> bool {
        let found = matches!(self.peek(), Some(Token::Word(word)) if word.eq_ignore_ascii_case(keyword));

        if found {
            self.position += 1;
        }

        found
    }

    fn expect(&mut self, keyword: &str) -> Result<(), NotPortable> {
        self.take(keyword).then_some(()).ok_or(NotPortable)
    }

    fn take_symbol(&mut self, symbol: &str) -> bool {
        let found = matches!(self.peek(), Some(Token::Symbol(found)) if *found == symbol);

        if found {
            self.position += 1;
        }

        found
    }

    /// A name, without the schema or the row that may qualify it.
    fn name(&mut self) -> Result<String, NotPortable> {
        loop {
            let name = match self.peek() {
                Some(Token::Word(word) | Token::Quoted(word)) => word.clone(),
                _ => return Err(NotPortable),
            };

            self.position += 1;

            if !self.take_symbol(".") {
                return Ok(name);
            }
        }
    }

    /// Names between parentheses, split by commas.
    fn names(&mut self) -> Result<Vec<String>, NotPortable> {
        if !self.take_symbol("(") {
            return Err(NotPortable);
        }

        let mut names = vec![self.name()?];

        while self.take_symbol(",") {
            names.push(self.name()?);
        }

        self.take_symbol(")").then_some(names).ok_or(NotPortable)
    }

    /// The SQL of the tokens from `start` to the one before `end`.
    fn text(&self, start: usize, end: usize) -> Result<String, NotPortable> {
        match (
            self.tokens.get(start),
            end.checked_sub(1).and_then(|last| self.tokens.get(last)),
        ) {
            (Some(first), Some(last)) if start < end => Ok(self.sql[first.start..last.end].to_owned()),
            _ => Err(NotPortable),
        }
    }

    /// The SQL from here to the end, taken.
    fn rest(&mut self) -> Result<String, NotPortable> {
        let text = self.text(self.position, self.tokens.len())?;

        self.position = self.tokens.len();

        Ok(text)
    }

    /// The position of the first keyword, from here, that no parenthesis or `case` encloses.
    fn find(&self, keyword: &str) -> Option<usize> {
        let mut depth = 0_i32;

        for (index, spanned) in self.tokens.iter().enumerate().skip(self.position) {
            match &spanned.token {
                Token::Symbol("(" | "[") => depth += 1,
                Token::Symbol(")" | "]") => depth -= 1,
                Token::Word(word) if word.eq_ignore_ascii_case("case") => depth += 1,
                Token::Word(word) if word.eq_ignore_ascii_case("end") => depth -= 1,
                Token::Word(word) if depth == 0 && word.eq_ignore_ascii_case(keyword) => return Some(index),
                _ => {}
            }
        }

        None
    }

    /// The parts of the tokens from here to `end`, split by the commas no parenthesis encloses.
    fn split_commas(&self, end: usize) -> Vec<(usize, usize)> {
        let mut parts = Vec::new();
        let mut depth = 0_i32;
        let mut start = self.position;

        for (index, spanned) in self.tokens.iter().enumerate().take(end).skip(self.position) {
            match &spanned.token {
                Token::Symbol("(" | "[") => depth += 1,
                Token::Symbol(")" | "]") => depth -= 1,
                Token::Word(word) if word.eq_ignore_ascii_case("case") => depth += 1,
                Token::Word(word) if word.eq_ignore_ascii_case("end") => depth -= 1,
                Token::Symbol(",") if depth == 0 => {
                    parts.push((start, index));
                    start = index + 1;
                }
                _ => {}
            }
        }

        parts.push((start, end));
        parts
    }
}

fn is_word(token: Option<&Token>, keyword: &str) -> bool {
    matches!(token, Some(Token::Word(word)) if word.eq_ignore_ascii_case(keyword))
}

/// The statements of a body, split by the semicolons that no block encloses: `begin … end`, `if … end if`, `case …
/// end`. A loop or a declaration is refused.
fn statements(tokens: &[Spanned]) -> Result<Vec<&[Spanned]>, NotPortable> {
    let mut statements = Vec::new();
    let mut depth = 0_i32;
    let mut start = 0;
    let mut index = 0;

    while index < tokens.len() {
        let token = &tokens[index].token;
        let first = index == start;

        match token {
            Token::Word(word) => match word.to_lowercase().as_str() {
                "loop" | "while" | "repeat" | "for" | "foreach" | "declare" | "elsif" | "elseif" => {
                    return Err(NotPortable);
                }
                // An `else` belongs to a `case`, or to an `if` with two branches, which isn't read.
                "else" if depth == 0 => return Err(NotPortable),
                // MySQL's `if(…)` is a function.
                "if" if matches!(tokens.get(index + 1).map(|next| &next.token), Some(Token::Symbol("("))) => {}
                "begin" | "if" if first => depth += 1,
                // A block within a block isn't read.
                "begin" | "if" => return Err(NotPortable),
                "case" => depth += 1,
                "end" => {
                    depth -= 1;

                    if ["if", "case"]
                        .iter()
                        .any(|keyword| is_word(tokens.get(index + 1).map(|next| &next.token), keyword))
                    {
                        index += 1;
                    }
                }
                _ => {}
            },
            Token::Symbol(";") if depth == 0 => {
                if index > start {
                    statements.push(&tokens[start..index]);
                }

                start = index + 1;
            }
            _ => {}
        }

        index += 1;
    }

    if depth != 0 {
        return Err(NotPortable);
    }

    if index > start {
        statements.push(&tokens[start..index]);
    }

    Ok(statements)
}

/// One statement of a body.
fn action(sql: &str, tokens: &[Spanned]) -> Result<Vec<Action>, NotPortable> {
    let mut reader = Reader::new(sql, tokens);
    let first = match reader.peek() {
        Some(Token::Word(word) | Token::Quoted(word)) => word.to_lowercase(),
        _ => return Err(NotPortable),
    };

    match first.as_str() {
        // MySQL: `set new.total = …, new.tax = …`.
        "set" => {
            reader.position += 1;

            reader
                .split_commas(tokens.len())
                .into_iter()
                .map(|(start, end)| assignment(&Reader::new(sql, &tokens[start..end])))
                .collect()
        }
        // PostgreSQL: `new.total := …`.
        "new" => Ok(vec![assignment(&reader)?]),
        "insert" | "update" | "delete" => Ok(vec![Action::Write(write(&mut reader)?)]),
        "if" => {
            reader.position += 1;

            let then = reader.find("then").ok_or(NotPortable)?;
            let condition = reader.text(reader.position, then)?;
            // The block ends with `end if`.
            let end = tokens.len().checked_sub(2).ok_or(NotPortable)?;

            if !is_word(tokens.get(end).map(|spanned| &spanned.token), "end") || end <= then + 1 {
                return Err(NotPortable);
            }

            match statements(&tokens[then + 1..end])?.as_slice() {
                [inner] => match action(sql, inner)?.as_slice() {
                    [
                        Action::Refuse {
                            condition: None,
                            message,
                        },
                    ] => Ok(vec![Action::Refuse {
                        condition: Some(condition),
                        message: message.clone(),
                    }]),
                    _ => Err(NotPortable),
                },
                _ => Err(NotPortable),
            }
        }
        // MySQL: `signal sqlstate '45000' set message_text = '…'`.
        "signal" => {
            reader.position += 1;
            reader.expect("sqlstate")?;
            reader.take("value");

            if !matches!(reader.peek(), Some(Token::Text(_))) {
                return Err(NotPortable);
            }

            reader.position += 1;
            reader.expect("set")?;
            reader.expect("message_text")?;

            if !reader.take_symbol("=") {
                return Err(NotPortable);
            }

            let message = text_literal(&mut reader)?;

            reader.is_done().then_some(()).ok_or(NotPortable)?;

            Ok(vec![Action::Refuse {
                condition: None,
                message,
            }])
        }
        // PostgreSQL: `raise exception '…'`, without parameters: `%%` writes `%`.
        "raise" => {
            reader.position += 1;
            reader.expect("exception")?;

            let message = text_literal(&mut reader)?;

            if !reader.is_done() || message.replace("%%", "").contains('%') {
                return Err(NotPortable);
            }

            Ok(vec![Action::Refuse {
                condition: None,
                message: message.replace("%%", "%"),
            }])
        }
        // SQLite: `select raise(abort, '…') where …`, or `select case when … then raise(abort, '…') end`.
        "select" => {
            reader.position += 1;

            if reader.take("case") {
                reader.expect("when")?;

                let then = reader.find("then").ok_or(NotPortable)?;
                let condition = reader.text(reader.position, then)?;

                reader.position = then + 1;

                let message = sqlite_raise(&mut reader)?;

                reader.expect("end")?;
                reader.is_done().then_some(()).ok_or(NotPortable)?;

                return Ok(vec![Action::Refuse {
                    condition: Some(condition),
                    message,
                }]);
            }

            let message = sqlite_raise(&mut reader)?;
            let condition = match reader.take("where") {
                true => Some(reader.rest()?),
                false => None,
            };

            reader.is_done().then_some(()).ok_or(NotPortable)?;

            Ok(vec![Action::Refuse { condition, message }])
        }
        _ => Err(NotPortable),
    }
}

/// `new.column = value`, or `:=` in PostgreSQL.
fn assignment(reader: &Reader) -> Result<Action, NotPortable> {
    let mut reader = Reader::new(reader.sql, reader.tokens);

    reader.expect("new").or_else(|_| match reader.peek() {
        Some(Token::Quoted(name)) if name.eq_ignore_ascii_case("new") => {
            reader.position += 1;
            Ok(())
        }
        _ => Err(NotPortable),
    })?;

    if !reader.take_symbol(".") {
        return Err(NotPortable);
    }

    let column = reader.name()?;

    if !reader.take_symbol(":=") && !reader.take_symbol("=") {
        return Err(NotPortable);
    }

    Ok(Action::Set {
        column,
        value: reader.rest()?,
    })
}

fn text_literal(reader: &mut Reader) -> Result<String, NotPortable> {
    match reader.peek() {
        Some(Token::Text(text)) => {
            let text = text.clone();

            reader.position += 1;
            Ok(text)
        }
        _ => Err(NotPortable),
    }
}

/// SQLite's `raise(abort, '…')`: `fail` refuses the change as well; `rollback` and `ignore` do otherwise.
fn sqlite_raise(reader: &mut Reader) -> Result<String, NotPortable> {
    reader.expect("raise")?;

    if !reader.take_symbol("(") || !(reader.take("abort") || reader.take("fail")) || !reader.take_symbol(",") {
        return Err(NotPortable);
    }

    let message = text_literal(reader)?;

    reader.take_symbol(")").then_some(message).ok_or(NotPortable)
}

/// An insert, an update or a delete.
fn write(reader: &mut Reader) -> Result<Write, NotPortable> {
    if reader.take("insert") {
        reader.expect("into")?;

        let table = reader.name()?;
        let columns = match reader.peek() {
            Some(Token::Symbol("(")) => reader.names()?,
            _ => Vec::new(),
        };

        if !reader.take("values") {
            return match reader.peek() {
                Some(Token::Word(word)) if word.eq_ignore_ascii_case("select") => Ok(Write::Insert {
                    table,
                    columns,
                    rows: Vec::new(),
                    query: Some(reader.rest()?),
                }),
                _ => Err(NotPortable),
            };
        }

        let mut rows = Vec::new();

        loop {
            let open = reader.position;

            if !matches!(reader.peek(), Some(Token::Symbol("("))) {
                return Err(NotPortable);
            }

            let close = expression::closing(reader.tokens, open).ok_or(NotPortable)?;

            rows.push(reader.text(open + 1, close)?);
            reader.position = close + 1;

            if !reader.take_symbol(",") {
                break;
            }
        }

        // `on conflict`, `on duplicate key` and the like are each engine's own.
        return reader
            .is_done()
            .then_some(Write::Insert {
                table,
                columns,
                rows,
                query: None,
            })
            .ok_or(NotPortable);
    }

    if reader.take("update") {
        let table = reader.name()?;

        reader.expect("set")?;

        let end = reader.find("where").unwrap_or(reader.tokens.len());
        let assignments = reader
            .split_commas(end)
            .into_iter()
            .map(|(start, end)| {
                let mut part = Reader::new(reader.sql, &reader.tokens[start..end]);
                let column = part.name()?;

                match part.take_symbol("=") {
                    true => Ok((column, part.rest()?)),
                    false => Err(NotPortable),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;

        reader.position = end;

        return Ok(Write::Update {
            table,
            assignments,
            condition: where_clause(reader)?,
        });
    }

    reader.expect("delete")?;
    reader.expect("from")?;

    let table = reader.name()?;

    Ok(Write::Delete {
        table,
        condition: where_clause(reader)?,
    })
}

fn where_clause(reader: &mut Reader) -> Result<Option<String>, NotPortable> {
    if reader.is_done() {
        return Ok(None);
    }

    reader.expect("where")?;
    reader.rest().map(Some)
}

/// The events after the timing: `insert or update of a, b or delete`, or one of them.
fn events(reader: &mut Reader) -> Result<(Vec<Event>, Vec<String>), NotPortable> {
    let mut events = Vec::new();
    let mut columns = Vec::new();

    loop {
        let event = match () {
            _ if reader.take("insert") => Event::Insert,
            _ if reader.take("update") => Event::Update,
            _ if reader.take("delete") => Event::Delete,
            _ => return Err(NotPortable),
        };

        if event == Event::Update && reader.take("of") {
            columns.push(reader.name()?);

            while reader.take_symbol(",") {
                columns.push(reader.name()?);
            }
        }

        events.push(event);

        if !reader.take("or") {
            return Ok((events, columns));
        }
    }
}

fn timing(reader: &mut Reader) -> Result<Timing, NotPortable> {
    match () {
        _ if reader.take("before") => Ok(Timing::Before),
        _ if reader.take("after") => Ok(Timing::After),
        _ => Err(NotPortable),
    }
}

/// `create trigger … for each row <body>`, as the cloning reads it from MySQL.
fn read_mysql(sql: &str) -> Result<Definition, NotPortable> {
    let tokens = expression::tokenize(sql, Family::Mysql)?;
    let mut reader = Reader::new(sql, &tokens);

    reader.expect("create")?;
    reader.expect("trigger")?;
    reader.name()?;

    let timing = timing(&mut reader)?;
    let (events, columns) = events(&mut reader)?;

    reader.expect("on")?;
    reader.name()?;
    reader.expect("for")?;
    reader.expect("each")?;
    reader.expect("row")?;

    let body = &tokens[reader.position..];
    let body = match body {
        [first, inner @ .., last] if is_word(Some(&first.token), "begin") && is_word(Some(&last.token), "end") => inner,
        body => body,
    };
    let mut actions = Vec::new();

    for statement in statements(body)? {
        actions.extend(action(sql, statement)?);
    }

    Ok(Definition {
        timing,
        events,
        columns,
        condition: None,
        actions,
    })
}

/// The function of a PostgreSQL trigger and the statement that makes the trigger, as the cloning reads them.
fn read_postgres(statements_sql: &[String]) -> Result<Definition, NotPortable> {
    // A trigger that runs a function of PostgreSQL itself has no body to translate.
    let [function, trigger] = statements_sql else {
        return Err(NotPortable);
    };
    let tokens = expression::tokenize(trigger, Family::Postgres)?;
    let mut reader = Reader::new(trigger, &tokens);

    reader.expect("create")?;
    reader.expect("trigger")?;
    reader.name()?;

    let timing = timing(&mut reader)?;
    let (events, columns) = events(&mut reader)?;

    reader.expect("on")?;
    reader.name()?;
    reader.expect("for")?;
    reader.expect("each")?;
    reader.expect("row")?;

    let condition = match reader.take("when") {
        true => {
            let open = reader.position;
            let close = expression::closing(&tokens, open).ok_or(NotPortable)?;
            let condition = reader.text(open + 1, close)?;

            reader.position = close + 1;
            Some(condition)
        }
        false => None,
    };

    reader.expect("execute")?;

    if !(reader.take("function") || reader.take("procedure")) {
        return Err(NotPortable);
    }

    reader.name()?;

    // The arguments of the function are read in its body by `tg_argv`, which the others don't have.
    if !reader.take_symbol("(") || !reader.take_symbol(")") || !reader.is_done() {
        return Err(NotPortable);
    }

    let body = plpgsql_body(function).ok_or(NotPortable)?;
    let tokens = expression::tokenize(body, Family::Postgres)?;
    let inner = match tokens.as_slice() {
        [first, inner @ .., last] if is_word(Some(&first.token), "begin") && is_word(Some(&last.token), "end") => inner,
        [first, inner @ .., last, semicolon]
            if is_word(Some(&first.token), "begin")
                && is_word(Some(&last.token), "end")
                && semicolon.token == Token::Symbol(";") =>
        {
            inner
        }
        _ => return Err(NotPortable),
    };
    let mut statements = statements(inner)?;
    let returned = match statements.last().map(|last| {
        last.iter()
            .map(|spanned| match &spanned.token {
                Token::Word(word) => word.to_lowercase(),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
    }) {
        Some(words) if words.first().map(String::as_str) == Some("return") => {
            statements.pop();
            words.get(1).cloned().filter(|_| words.len() == 2)
        }
        _ => None,
    };

    let mut actions = Vec::new();

    for statement in statements {
        actions.extend(action(body, statement)?);
    }

    // Before the change, the row returned is the one written: `new`, or `old` for a delete. Another, or none, would
    // change it otherwise, unless the change is always refused. After the change, it is ignored.
    if timing == Timing::Before {
        let expected = match events.as_slice() {
            [Event::Delete] => "old",
            events if !events.contains(&Event::Delete) => "new",
            _ => return Err(NotPortable),
        };
        let refused = matches!(actions.last(), Some(Action::Refuse { condition: None, .. }));

        if returned.as_deref() != Some(expected) && !(returned.is_none() && refused) {
            return Err(NotPortable);
        }
    }

    Ok(Definition {
        timing,
        events,
        columns,
        condition,
        actions,
    })
}

/// The body of a PL/pgSQL function, between the dollar quotes of `pg_get_functiondef`.
fn plpgsql_body(function: &str) -> Option<&str> {
    let lower = function.to_lowercase();

    if !lower.contains("language plpgsql") {
        return None;
    }

    let open = ["\nas $", " as $"]
        .iter()
        .find_map(|marker| lower.find(marker).map(|found| found + marker.len() - 1))?;
    let tag_end = function[open + 1..].find('$')? + open + 2;
    let tag = &function[open..tag_end];
    let close = function[tag_end..].find(tag)? + tag_end;

    Some(function[tag_end..close].trim())
}

/// `create trigger …`, as SQLite keeps it.
fn read_sqlite(sql: &str) -> Result<Definition, NotPortable> {
    let tokens = expression::tokenize(sql, Family::Sqlite)?;
    let mut reader = Reader::new(sql, &tokens);

    reader.expect("create")?;

    if !reader.take("temp") {
        reader.take("temporary");
    }

    reader.expect("trigger")?;

    if reader.take("if") {
        reader.expect("not")?;
        reader.expect("exists")?;
    }

    reader.name()?;

    // SQLite runs a trigger before the change unless it says otherwise.
    let timing = timing(&mut reader).unwrap_or(Timing::Before);
    let (events, columns) = events(&mut reader)?;

    reader.expect("on")?;
    reader.name()?;

    if reader.take("for") {
        reader.expect("each")?;
        reader.expect("row")?;
    }

    let begin = reader.find("begin").ok_or(NotPortable)?;
    let condition = match reader.take("when") {
        true => Some(reader.text(reader.position, begin)?),
        false => None,
    };

    if reader.position < begin && condition.is_none() {
        return Err(NotPortable);
    }

    let body = match &tokens[begin + 1..] {
        [inner @ .., last] if is_word(Some(&last.token), "end") => inner,
        _ => return Err(NotPortable),
    };
    let mut actions = Vec::new();

    for statement in statements(body)? {
        actions.extend(action(sql, statement)?);
    }

    Ok(Definition {
        timing,
        events,
        columns,
        condition,
        actions,
    })
}

/// Whether an expression reads only the rows of the trigger: a name of its own would be a variable, which the
/// others don't have.
fn reads_rows_only(sql: &str, family: Family) -> Result<(), NotPortable> {
    let tokens = expression::tokenize(sql, family)?;

    for (index, spanned) in tokens.iter().enumerate() {
        let name = match &spanned.token {
            Token::Word(word) if !expression::is_keyword(word) => word,
            Token::Quoted(name) => name,
            _ => continue,
        };
        let previous = index.checked_sub(1).map(|previous| &tokens[previous].token);
        let next = tokens.get(index + 1).map(|next| &next.token);
        let read = match (previous, next) {
            (_, Some(Token::Symbol("("))) => true,
            (_, Some(Token::Symbol("."))) => ["new", "old"].contains(&name.to_lowercase().as_str()),
            (Some(Token::Symbol("." | "::")), _) => true,
            (Some(Token::Word(word)), _) => word.eq_ignore_ascii_case("as"),
            _ => false,
        };

        if !read {
            return Err(NotPortable);
        }
    }

    Ok(())
}

struct Writer {
    translator: Translator,
    source: Family,
    target: Family,
}

impl Writer {
    fn quote(&self, name: &str) -> String {
        quote(self.target, name)
    }

    fn expression(&self, sql: &str) -> Result<String, NotPortable> {
        reads_rows_only(sql, self.source)?;
        self.translator.translate(sql)
    }

    fn write(&self, write: &Write) -> Result<String, NotPortable> {
        let condition = |condition: &Option<String>| -> Result<String, NotPortable> {
            match condition {
                Some(condition) => Ok(format!(" where {}", self.translator.translate(condition)?)),
                None => Ok(String::new()),
            }
        };

        Ok(match write {
            Write::Insert {
                table,
                columns,
                rows,
                query,
            } => {
                let columns = match columns.is_empty() {
                    true => String::new(),
                    false => format!(
                        " ({})",
                        columns
                            .iter()
                            .map(|column| self.quote(column))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                };
                let values = match query {
                    Some(query) => self.translator.translate(query)?,
                    None => format!(
                        "values {}",
                        rows.iter()
                            .map(|row| Ok(format!("({})", self.translator.translate(row)?)))
                            .collect::<Result<Vec<_>, NotPortable>>()?
                            .join(", ")
                    ),
                };

                format!("insert into {}{columns} {values}", self.quote(table))
            }
            Write::Update {
                table,
                assignments,
                condition: where_condition,
            } => format!(
                "update {} set {}{}",
                self.quote(table),
                assignments
                    .iter()
                    .map(|(column, value)| Ok(format!(
                        "{} = {}",
                        self.quote(column),
                        self.translator.translate(value)?
                    )))
                    .collect::<Result<Vec<_>, NotPortable>>()?
                    .join(", "),
                condition(where_condition)?
            ),
            Write::Delete {
                table,
                condition: where_condition,
            } => format!("delete from {}{}", self.quote(table), condition(where_condition)?),
        })
    }

    /// The name of each trigger the target makes: the source's, with its event when there are several.
    fn names(definition: &Definition, name: &str) -> Vec<(Event, String)> {
        definition
            .events
            .iter()
            .map(|event| match definition.events.len() {
                1 => (*event, name.to_owned()),
                _ => (*event, format!("{name}_{}", event.word())),
            })
            .collect()
    }

    fn timing(definition: &Definition) -> &'static str {
        match definition.timing {
            Timing::Before => "before",
            Timing::After => "after",
        }
    }

    /// MySQL runs a trigger for one event, whatever columns it updates, with its condition in its body. It refuses
    /// a trigger that writes into its own table when it runs, not when it is made.
    fn mysql(&self, definition: &Definition, name: &str, table: &str) -> Result<Vec<Translated>, NotPortable> {
        let writes_its_table = definition.actions.iter().any(|action| match action {
            Action::Write(
                Write::Insert { table: written, .. }
                | Write::Update { table: written, .. }
                | Write::Delete { table: written, .. },
            ) => written.eq_ignore_ascii_case(table),
            _ => false,
        });

        if !definition.columns.is_empty() || writes_its_table {
            return Err(NotPortable);
        }

        let mut body = definition
            .actions
            .iter()
            .map(|action| {
                Ok(match action {
                    Action::Set { column, value } => {
                        format!("set new.{} = {}", self.quote(column), self.expression(value)?)
                    }
                    Action::Write(write) => self.write(write)?,
                    Action::Refuse { condition, message } => {
                        let signal = format!(
                            "signal sqlstate '45000' set message_text = {}",
                            literal(self.target, message)
                        );

                        match condition {
                            Some(condition) => format!("if {} then {signal}; end if", self.expression(condition)?),
                            None => signal,
                        }
                    }
                })
            })
            .collect::<Result<Vec<String>, NotPortable>>()?;

        if let Some(condition) = &definition.condition {
            body = vec![format!(
                "if {} then {}; end if",
                self.expression(condition)?,
                body.join("; ")
            )];
        }

        Ok(Self::names(definition, name)
            .into_iter()
            .map(|(event, name)| Translated {
                statements: vec![format!(
                    "create trigger {} {} {} on {} for each row begin {}; end",
                    self.quote(&name),
                    Self::timing(definition),
                    event.word(),
                    self.quote(table),
                    body.join("; ")
                )],
                name,
            })
            .collect())
    }

    /// PostgreSQL runs a function of its own for the trigger, which returns the row to write.
    fn postgres(&self, definition: &Definition, name: &str, table: &str) -> Result<Vec<Translated>, NotPortable> {
        let mut body = definition
            .actions
            .iter()
            .map(|action| {
                Ok(match action {
                    Action::Set { column, value } => {
                        format!("new.{} := {};", self.quote(column), self.expression(value)?)
                    }
                    Action::Write(write) => format!("{};", self.write(write)?),
                    Action::Refuse { condition, message } => {
                        // The message is a parameter: a `%` in it is written as it is.
                        let raise = format!("raise exception '%', {};", literal(self.target, message));

                        match condition {
                            Some(condition) => format!("if {} then {raise} end if;", self.expression(condition)?),
                            None => raise,
                        }
                    }
                })
            })
            .collect::<Result<Vec<String>, NotPortable>>()?;

        body.push(
            match (definition.timing, definition.events.as_slice()) {
                (Timing::After, _) => "return null;",
                (Timing::Before, [Event::Delete]) => "return old;",
                (Timing::Before, events) if events.contains(&Event::Delete) => {
                    "if tg_op = 'DELETE' then return old; end if; return new;"
                }
                (Timing::Before, _) => "return new;",
            }
            .to_owned(),
        );

        let body = body.join(" ");

        if body.contains("$opendb$") {
            return Err(NotPortable);
        }

        let function = self.quote(&format!("{table}_{name}"));
        let events = definition
            .events
            .iter()
            .map(|event| match (event, definition.columns.is_empty()) {
                (Event::Update, false) => format!(
                    "update of {}",
                    definition
                        .columns
                        .iter()
                        .map(|column| self.quote(column))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                (event, _) => event.word().to_owned(),
            })
            .collect::<Vec<_>>()
            .join(" or ");
        let condition = match &definition.condition {
            Some(condition) => format!(" when ({})", self.expression(condition)?),
            None => String::new(),
        };

        Ok(vec![Translated {
            name: name.to_owned(),
            statements: vec![
                format!(
                    "create or replace function {function}() returns trigger language plpgsql as $opendb$ begin {body} end $opendb$"
                ),
                format!(
                    "create trigger {} {} {events} on {}{condition} for each row execute procedure {function}()",
                    self.quote(name),
                    Self::timing(definition),
                    self.quote(table)
                ),
            ],
        }])
    }

    /// SQLite runs a trigger for one event, and can't give values to the new row.
    fn sqlite(&self, definition: &Definition, name: &str, table: &str) -> Result<Vec<Translated>, NotPortable> {
        let body = definition
            .actions
            .iter()
            .map(|action| {
                Ok(match action {
                    Action::Set { .. } => return Err(NotPortable),
                    Action::Write(write) => format!("{};", self.write(write)?),
                    Action::Refuse { condition, message } => {
                        let raise = format!("select raise(abort, {})", literal(self.target, message));

                        match condition {
                            Some(condition) => format!("{raise} where {};", self.expression(condition)?),
                            None => format!("{raise};"),
                        }
                    }
                })
            })
            .collect::<Result<Vec<String>, NotPortable>>()?
            .join(" ");
        let condition = match &definition.condition {
            Some(condition) => format!(" when {}", self.expression(condition)?),
            None => String::new(),
        };
        let columns = match definition.columns.is_empty() {
            true => String::new(),
            false => format!(
                " of {}",
                definition
                    .columns
                    .iter()
                    .map(|column| self.quote(column))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };

        Ok(Self::names(definition, name)
            .into_iter()
            .map(|(event, name)| Translated {
                statements: vec![format!(
                    "create trigger {} {} {}{} on {} for each row{condition} begin {body} end",
                    self.quote(&name),
                    Self::timing(definition),
                    event.word(),
                    match event {
                        Event::Update => columns.as_str(),
                        _ => "",
                    },
                    self.quote(table)
                )],
                name,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(table: &str, statements: &[&str]) -> TriggerSchema {
        TriggerSchema {
            name: "check_order".to_owned(),
            table: table.to_owned(),
            statements: statements.iter().map(|statement| (*statement).to_owned()).collect(),
            sql_mode: None,
        }
    }

    fn statements(trigger: &TriggerSchema, source: Family, target: Family) -> Result<Vec<String>, NotPortable> {
        Ok(translate(trigger, source, target)?
            .into_iter()
            .flat_map(|translated| translated.statements)
            .collect())
    }

    const POSTGRES_FUNCTION: &str = "CREATE OR REPLACE FUNCTION public.check_order()\n RETURNS trigger\n LANGUAGE plpgsql\n\
        AS $function$\nbegin\n  NEW.total := NEW.price * NEW.quantity;\n  \
        if NEW.price > 1000 then raise exception 'Price over 100%%'; end if;\n  return new;\nend;\n$function$\n";

    #[test]
    fn a_postgres_trigger_is_written_for_mysql() {
        let trigger = trigger(
            "orders",
            &[
                POSTGRES_FUNCTION,
                "CREATE TRIGGER check_order BEFORE INSERT OR UPDATE ON public.orders FOR EACH ROW \
                 WHEN ((new.quantity > 0)) EXECUTE FUNCTION check_order()",
            ],
        );

        assert_eq!(
            statements(&trigger, Family::Postgres, Family::Mysql),
            Ok(["insert", "update"]
                .iter()
                .map(|event| format!(
                    "create trigger `check_order_{event}` before {event} on `orders` for each row begin \
                     if (new.`quantity` > 0) then set new.`total` = new.`price` * new.`quantity`; \
                     if new.`price` > 1000 then signal sqlstate '45000' set message_text = 'Price over 100%'; end if; \
                     end if; end"
                ))
                .collect())
        );
        // SQLite can't give values to the new row.
        assert_eq!(statements(&trigger, Family::Postgres, Family::Sqlite), Err(NotPortable));
    }

    #[test]
    fn a_sqlite_trigger_is_written_for_postgres() {
        let trigger = trigger(
            "orders",
            &[
                "CREATE TRIGGER check_order AFTER UPDATE OF price, quantity ON orders WHEN new.price <> old.price \
               BEGIN SELECT RAISE(ABORT, 'Locked') WHERE old.locked = 1; \
               INSERT INTO audit (order_id, note) VALUES (new.id, 'it''s changed'); \
               UPDATE totals SET amount = amount - old.price + new.price WHERE id = 1; END",
            ],
        );

        assert_eq!(
            statements(&trigger, Family::Sqlite, Family::Postgres),
            Ok(vec![
                "create or replace function \"orders_check_order\"() returns trigger language plpgsql as $opendb$ \
                 begin if old.\"locked\" = 1 then raise exception '%', 'Locked'; end if; \
                 insert into \"audit\" (\"order_id\", \"note\") values (new.\"id\", 'it''s changed'); \
                 update \"totals\" set \"amount\" = \"amount\" - old.\"price\" + new.\"price\" where \"id\" = 1; \
                 return null; end $opendb$"
                    .to_owned(),
                "create trigger \"check_order\" after update of \"price\", \"quantity\" on \"orders\" \
                 when (new.\"price\" <> old.\"price\") for each row execute procedure \"orders_check_order\"()"
                    .to_owned(),
            ])
        );
        // MySQL runs a trigger whatever columns are updated.
        assert_eq!(statements(&trigger, Family::Sqlite, Family::Mysql), Err(NotPortable));
    }

    #[test]
    fn a_mysql_trigger_is_written_for_sqlite() {
        let trigger = trigger(
            "orders",
            &[
                "create trigger `check_order` AFTER DELETE on `orders` for each row BEGIN \
               DELETE FROM lines WHERE order_id = OLD.id; \
               IF OLD.paid THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'Paid'; END IF; END",
            ],
        );

        assert_eq!(
            statements(&trigger, Family::Mysql, Family::Sqlite),
            Ok(vec![
                "create trigger \"check_order\" after delete on \"orders\" for each row begin \
                 delete from \"lines\" where \"order_id\" = old.\"id\"; \
                 select raise(abort, 'Paid') where old.\"paid\"; end"
                    .to_owned()
            ])
        );
    }

    #[test]
    fn what_the_others_cant_run_is_refused() {
        let returns_null = POSTGRES_FUNCTION.replace("return new", "return null");
        let reads_a_variable = POSTGRES_FUNCTION.replace("NEW.price * NEW.quantity", "tg_nargs");
        let refused = [
            // A variable, a loop, a statement-level trigger, an argument and a row left out.
            (
                Family::Mysql,
                vec!["create trigger `t` BEFORE INSERT on `orders` for each row SET @count = @count + 1"],
            ),
            (
                Family::Mysql,
                vec![
                    "create trigger `t` AFTER INSERT on `orders` for each row BEGIN \
                      WHILE NEW.id > 0 DO DELETE FROM lines; END WHILE; END",
                ],
            ),
            (
                Family::Postgres,
                vec![
                    POSTGRES_FUNCTION,
                    "CREATE TRIGGER t BEFORE INSERT ON public.orders FOR EACH STATEMENT EXECUTE FUNCTION f()",
                ],
            ),
            (
                Family::Postgres,
                vec![
                    POSTGRES_FUNCTION,
                    "CREATE TRIGGER t BEFORE INSERT ON public.orders FOR EACH ROW EXECUTE FUNCTION f('a')",
                ],
            ),
            (
                Family::Postgres,
                vec![
                    &returns_null,
                    "CREATE TRIGGER t BEFORE INSERT ON public.orders FOR EACH ROW EXECUTE FUNCTION f()",
                ],
            ),
            (
                Family::Sqlite,
                vec!["CREATE TRIGGER t AFTER INSERT ON orders BEGIN SELECT RAISE(IGNORE); END"],
            ),
            // A name of its own reads a variable, which only PostgreSQL has here.
            (
                Family::Postgres,
                vec![
                    &reads_a_variable,
                    "CREATE TRIGGER t BEFORE INSERT ON public.orders FOR EACH ROW EXECUTE FUNCTION f()",
                ],
            ),
        ];

        for (source, sql) in refused {
            let target = match source {
                Family::Mysql => Family::Postgres,
                _ => Family::Mysql,
            };

            assert_eq!(
                statements(&trigger("orders", &sql), source, target),
                Err(NotPortable),
                "{sql:?}"
            );
        }

        // MySQL refuses a trigger that writes into its own table, once it runs.
        let own_table = trigger(
            "audit",
            &["CREATE TRIGGER t AFTER INSERT ON audit BEGIN UPDATE audit SET kind = 'order' WHERE id = new.id; END"],
        );

        assert_eq!(statements(&own_table, Family::Sqlite, Family::Mysql), Err(NotPortable));
        assert!(statements(&own_table, Family::Sqlite, Family::Postgres).is_ok());
    }
}
