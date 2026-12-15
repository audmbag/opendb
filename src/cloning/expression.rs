//! The SQL expressions of a schema, such as those of generated columns, checks and views, written for another engine.
//! An expression is read as tokens, then translated where both engines agree on its meaning. Anything else is refused
//! rather than guessed: a function, an operator or a cast that would compute another value in the target.

use crate::cloning::connection::quote;
use crate::cloning::ddl::literal;
use crate::cloning::schema::{Family, Kind, mysql_kind, postgres_kind, sqlite_kind};

/// An expression no known translation keeps the meaning of in the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotPortable;

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    /// A keyword, or a name left unquoted.
    Word(String),
    /// A quoted name.
    Quoted(String),
    Text(String),
    Number(String),
    Symbol(&'static str),
    /// The prefix of a literal another engine writes otherwise, such as PostgreSQL's `E'…'` or a blob's `X'…'`.
    Prefix(String),
}

/// A token and where it is in the SQL it was read from.
#[derive(Clone, Debug)]
pub struct Spanned {
    pub token: Token,
    pub start: usize,
    pub end: usize,
}

/// The operators of several characters, the longest first.
const SYMBOLS: [&str; 31] = [
    "!~~", "~~*", "::", ":=", "||", "<=", ">=", "<>", "!=", "==", "~~", "<<", ">>", "(", ")", "[", "]", ",", ".", ";",
    "+", "-", "*", "/", "%", "=", "<", ">", "!", "~", "&",
];

/// The words the translation keeps as they are: every other word is a name, quoted for the target.
const KEYWORDS: [&str; 41] = [
    "and",
    "or",
    "not",
    "is",
    "null",
    "true",
    "false",
    "case",
    "when",
    "then",
    "else",
    "end",
    "in",
    "between",
    "like",
    "as",
    "distinct",
    "select",
    "from",
    "where",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "outer",
    "cross",
    "on",
    "group",
    "by",
    "order",
    "having",
    "limit",
    "offset",
    "union",
    "all",
    "asc",
    "desc",
    "exists",
    "escape",
    "current_date",
];

/// The words of a type that follow its first one, such as `character varying` or `timestamp without time zone`.
const TYPE_WORDS: [&str; 6] = ["varying", "precision", "with", "without", "time", "zone"];

pub fn is_keyword(word: &str) -> bool {
    let lower = word.to_lowercase();

    KEYWORDS.contains(&lower.as_str()) || lower == "current_timestamp"
}

/// The tokens of the SQL as the engine writes it; refused when it holds what this reader doesn't know, such as an
/// escape string of PostgreSQL or a parameter.
pub fn tokenize(sql: &str, family: Family) -> Result<Vec<Spanned>, NotPortable> {
    let mut tokens = Vec::new();
    let mut position = 0;

    while let Some(current) = sql[position..].chars().next() {
        let start = position;
        let rest = &sql[position..];

        if current.is_whitespace() {
            position += current.len_utf8();
            continue;
        }

        if rest.starts_with("--") {
            position += rest.find('\n').unwrap_or(rest.len());
            continue;
        }

        if rest.starts_with("/*") {
            position += rest.find("*/").map_or(rest.len(), |end| end + 2);
            continue;
        }

        let token = match current {
            '\'' => {
                let (text, length) = quoted(rest, '\'', family == Family::Mysql)?;

                position += length;
                Token::Text(text)
            }
            '"' if family == Family::Mysql => {
                let (text, length) = quoted(rest, '"', true)?;

                position += length;
                Token::Text(text)
            }
            '"' | '`' => {
                let (name, length) = quoted(rest, current, false)?;

                position += length;
                Token::Quoted(name)
            }
            '[' if family == Family::Sqlite => {
                let end = rest.find(']').ok_or(NotPortable)?;

                position += end + 1;
                Token::Quoted(rest[1..end].to_owned())
            }
            _ if current.is_ascii_digit()
                || (current == '.' && rest[1..].starts_with(|next: char| next.is_ascii_digit())) =>
            {
                let length = number_length(rest);

                position += length;
                Token::Number(rest[..length].to_owned())
            }
            _ if current.is_alphabetic() || current == '_' => {
                let length = rest
                    .find(|next: char| !(next.is_alphanumeric() || next == '_' || next == '$'))
                    .unwrap_or(rest.len());
                let word = &rest[..length];

                position += length;

                // A literal with a prefix: MySQL's character set, which says nothing of the value, or a kind of
                // literal another engine writes otherwise, such as `E'…'` or `X'…'`.
                match sql[position..].starts_with('\'') {
                    true if family == Family::Mysql && word.starts_with('_') => continue,
                    true => Token::Prefix(word.to_owned()),
                    false => Token::Word(word.to_owned()),
                }
            }
            _ => {
                let symbol = SYMBOLS
                    .iter()
                    .find(|symbol| rest.starts_with(**symbol))
                    .ok_or(NotPortable)?;

                position += symbol.len();
                Token::Symbol(symbol)
            }
        };

        tokens.push(Spanned {
            token,
            start,
            end: position,
        });
    }

    Ok(tokens)
}

/// The content of a quoted text or name, its quotes doubled or, in MySQL's texts, escaped by a backslash; and how many
/// bytes it takes.
fn quoted(rest: &str, quote: char, backslash: bool) -> Result<(String, usize), NotPortable> {
    let mut content = String::new();
    let mut characters = rest.char_indices().skip(1);

    while let Some((index, current)) = characters.next() {
        match current {
            '\\' if backslash => {
                let (_, escaped) = characters.next().ok_or(NotPortable)?;

                let unescaped = match escaped {
                    '0' => '\0',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'b' => '\u{8}',
                    'Z' => '\u{1a}',
                    other => other,
                };

                // `\%` and `\_` keep their backslash, for the patterns of `like`.
                if matches!(escaped, '%' | '_') {
                    content.push('\\');
                }

                content.push(unescaped);
            }
            _ if current == quote => match rest[index + 1..].starts_with(quote) {
                true => {
                    characters.next();
                    content.push(quote);
                }
                false => return Ok((content, index + 1)),
            },
            other => content.push(other),
        }
    }

    Err(NotPortable)
}

fn number_length(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    let mut length = 0;
    let digits = |length: &mut usize| {
        while bytes.get(*length).is_some_and(u8::is_ascii_digit) {
            *length += 1;
        }
    };

    digits(&mut length);

    if bytes.get(length) == Some(&b'.') {
        length += 1;
        digits(&mut length);
    }

    if matches!(bytes.get(length), Some(b'e' | b'E'))
        && bytes
            .get(length + 1)
            .is_some_and(|next| next.is_ascii_digit() || *next == b'+' || *next == b'-')
    {
        length += 2;
        digits(&mut length);
    }

    length
}

/// The names an expression reads, such as the columns of `lower(email)`: neither the functions it calls, nor the
/// types it casts to, nor the qualifiers of other names, nor a collation.
pub fn names(sql: &str, family: Family) -> Result<Vec<String>, NotPortable> {
    let tokens = tokenize(sql, family)?;
    let mut names = Vec::new();

    for (index, spanned) in tokens.iter().enumerate() {
        let name = match &spanned.token {
            Token::Word(word) if !is_keyword(word) && !word.eq_ignore_ascii_case("collate") => word,
            Token::Quoted(name) => name,
            _ => continue,
        };
        let previous = index.checked_sub(1).map(|previous| &tokens[previous].token);
        let next = tokens.get(index + 1).map(|next| &next.token);
        let typed = match previous {
            Some(Token::Symbol("::")) => true,
            Some(Token::Word(word)) => ["as", "collate"].contains(&word.to_lowercase().as_str()),
            _ => false,
        };

        if !typed && !matches!(next, Some(Token::Symbol("(" | "."))) {
            names.push(name.clone());
        }
    }

    Ok(names)
}

/// The index of the token that closes the parenthesis or bracket opened at `open`.
pub fn closing(tokens: &[Spanned], open: usize) -> Option<usize> {
    let mut depth = 0_usize;

    for (index, spanned) in tokens.iter().enumerate().skip(open) {
        match spanned.token {
            Token::Symbol("(" | "[") => depth += 1,
            Token::Symbol(")" | "]") => {
                depth -= 1;

                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }

    None
}

/// The tokens as a tree: parentheses, brackets and calls hold what they enclose.
#[derive(Clone, Debug, PartialEq)]
enum Node {
    Token(Token),
    Group(Vec<Node>),
    /// What a bracket encloses, such as the items of a PostgreSQL array.
    Brackets(Vec<Node>),
    Call {
        name: String,
        arguments: Vec<Node>,
    },
}

fn parse(tokens: Vec<Token>) -> Result<Vec<Node>, NotPortable> {
    let mut stack: Vec<(Option<&'static str>, Vec<Node>)> = vec![(None, Vec::new())];

    for token in tokens {
        match token {
            Token::Symbol(open @ ("(" | "[")) => stack.push((Some(open), Vec::new())),
            Token::Symbol(close @ (")" | "]")) => {
                let (open, nodes) = stack.pop().ok_or(NotPortable)?;
                let parent = &mut stack.last_mut().ok_or(NotPortable)?.1;

                match (open, close) {
                    (Some("["), "]") => parent.push(Node::Brackets(nodes)),
                    (Some("("), ")") => {
                        let name = match parent.last() {
                            Some(Node::Token(Token::Word(word))) if !is_keyword(word) => Some(word.clone()),
                            Some(Node::Token(Token::Quoted(name))) => Some(name.clone()),
                            _ => None,
                        };

                        match name {
                            Some(name) => {
                                parent.pop();
                                parent.push(Node::Call { name, arguments: nodes });
                            }
                            None => parent.push(Node::Group(nodes)),
                        }
                    }
                    _ => return Err(NotPortable),
                }
            }
            token => stack.last_mut().ok_or(NotPortable)?.1.push(Node::Token(token)),
        }
    }

    match stack.pop() {
        Some((None, nodes)) if stack.is_empty() => Ok(nodes),
        _ => Err(NotPortable),
    }
}

/// The translation of the expressions of one engine into another's.
#[derive(Clone, Copy, Debug)]
pub struct Translator {
    pub source: Family,
    pub target: Family,
    /// In the body of a trigger, `new` and `old` name the rows it runs for, which no engine quotes.
    rows: bool,
}

impl Translator {
    pub fn new(source: Family, target: Family) -> Self {
        Self {
            source,
            target,
            rows: false,
        }
    }

    /// The translation of the expressions of a trigger.
    pub fn in_trigger(self) -> Self {
        Self { rows: true, ..self }
    }

    /// The expression as the target writes it. One engine's expression is kept as it is in another of its family.
    pub fn translate(self, sql: &str) -> Result<String, NotPortable> {
        let sql = sql.trim().trim_end_matches(';');

        if sql.is_empty() {
            return Err(NotPortable);
        }

        if self.source == self.target {
            return Ok(sql.to_owned());
        }

        let tokens = tokenize(sql, self.source)?
            .into_iter()
            .map(|spanned| spanned.token)
            .collect();
        let nodes = self.nodes(parse(tokens)?)?;

        Ok(render(&nodes, self.target))
    }

    fn nodes(self, input: Vec<Node>) -> Result<Vec<Node>, NotPortable> {
        let mut output: Vec<Node> = Vec::with_capacity(input.len());
        let mut index = 0;

        while index < input.len() {
            let node = input[index].clone();

            index += 1;

            match node {
                Node::Group(nodes) => output.push(Node::Group(self.nodes(nodes)?)),
                Node::Brackets(_) | Node::Token(Token::Prefix(_)) => return Err(NotPortable),
                // MySQL's `current_timestamp()`.
                Node::Token(Token::Word(word))
                    if is_keyword(&word) && input.get(index) == Some(&Node::Group(Vec::new())) =>
                {
                    output.push(Node::Token(Token::Word(word.to_lowercase())));
                    index += 1;
                }
                Node::Call { name, arguments } => output.push(self.call(&name, arguments)?),
                Node::Token(Token::Word(word) | Token::Quoted(word))
                    if self.rows
                        && ["new", "old"].contains(&word.to_lowercase().as_str())
                        && input.get(index) == Some(&Node::Token(Token::Symbol("."))) =>
                {
                    output.push(Node::Token(Token::Word(word.to_lowercase())));
                }
                Node::Token(Token::Word(word)) => output.push(match is_keyword(&word) {
                    true => Node::Token(Token::Word(word.to_lowercase())),
                    false => Node::Token(Token::Quoted(word)),
                }),
                Node::Token(token @ (Token::Quoted(_) | Token::Text(_) | Token::Number(_))) => {
                    output.push(Node::Token(token))
                }
                Node::Token(Token::Symbol("::")) => {
                    let (length, droppable) = cast_type(&input[index..]).ok_or(NotPortable)?;

                    if !droppable && !output.last().is_some_and(is_literal) {
                        return Err(NotPortable);
                    }

                    index += length;
                }
                Node::Token(Token::Symbol(symbol @ ("=" | "<>" | "!=")))
                    if comparison_list(&input[index..]).is_some() =>
                {
                    let (all, inner, length) = comparison_list(&input[index..]).ok_or(NotPortable)?;

                    // `= any` is `in`, `<> all` is `not in`: the other two compare otherwise.
                    if (symbol != "=") != all {
                        return Err(NotPortable);
                    }

                    output.push(word(if all { "not in" } else { "in" }));
                    output.push(Node::Group(self.nodes(array_items(inner)?)?));
                    index += length;
                }
                Node::Token(Token::Symbol(symbol)) => output.push(match symbol {
                    "==" => Node::Token(Token::Symbol("=")),
                    "!=" => Node::Token(Token::Symbol("<>")),
                    "~~" => word("like"),
                    "!~~" => word("not like"),
                    // MySQL divides integers into a decimal, the others into an integer, and SQLite stores a
                    // decimal without its decimals as an integer: no division keeps its value from one to another.
                    "," | "." | "+" | "-" | "*" | "%" | "=" | "<" | ">" | "<=" | ">=" | "<>" | "||" => {
                        Node::Token(Token::Symbol(symbol))
                    }
                    _ => return Err(NotPortable),
                }),
            }
        }

        Ok(output)
    }

    fn call(self, name: &str, arguments: Vec<Node>) -> Result<Node, NotPortable> {
        let lower = name.to_lowercase();
        let raw_arguments = split_arguments(arguments);
        let count = raw_arguments.len();

        if lower == "cast" {
            return self.cast(raw_arguments);
        }

        let arguments = raw_arguments
            .into_iter()
            .map(|argument| self.nodes(argument))
            .collect::<Result<Vec<_>, _>>()?;
        let call = |name: &str, arguments: Vec<Vec<Node>>| Node::Call {
            name: name.to_owned(),
            arguments: join_arguments(arguments),
        };
        let (mysql, sqlite) = (self.target == Family::Mysql, self.target == Family::Sqlite);

        Ok(match lower.as_str() {
            "upper" | "lower" | "coalesce" | "nullif" | "abs" | "round" | "trim" | "ltrim" | "rtrim" | "replace"
            | "substr" | "count" | "sum" | "avg" => call(&lower, arguments),
            // SQLite's min and max of several values are the others' least and greatest.
            "min" | "max" if count >= 2 && self.source == Family::Sqlite => {
                call(if lower == "min" { "least" } else { "greatest" }, arguments)
            }
            "min" | "max" => call(&lower, arguments),
            "greatest" if sqlite => call("max", arguments),
            "least" if sqlite => call("min", arguments),
            "greatest" | "least" => call(&lower, arguments),
            "ucase" => call("upper", arguments),
            "lcase" => call("lower", arguments),
            "ifnull" => call("coalesce", arguments),
            "char_length" | "character_length" => call(if sqlite { "length" } else { "char_length" }, arguments),
            // MySQL counts the bytes of a text, the others its characters.
            "length" if self.source == Family::Mysql => match self.target {
                Family::Postgres => call("octet_length", arguments),
                _ => return Err(NotPortable),
            },
            "length" => call(if mysql { "char_length" } else { "length" }, arguments),
            // MySQL's concat is null when one of its values is, as `||` is; elsewhere it skips them, as concat_ws.
            "concat" if self.source == Family::Mysql => {
                let mut nodes = Vec::new();

                for (position, argument) in arguments.into_iter().enumerate() {
                    if position > 0 {
                        nodes.push(Node::Token(Token::Symbol("||")));
                    }

                    nodes.push(Node::Group(argument));
                }

                Node::Group(nodes)
            }
            "concat" if mysql => {
                let mut with_separator = vec![vec![Node::Token(Token::Text(String::new()))]];

                with_separator.extend(arguments);
                call("concat_ws", with_separator)
            }
            "concat" => call("concat", arguments),
            "if" if self.source == Family::Mysql && count == 3 => {
                let mut parts = arguments.into_iter();
                let mut nodes = vec![word("case"), word("when")];

                nodes.extend(parts.next().unwrap_or_default());
                nodes.push(word("then"));
                nodes.extend(parts.next().unwrap_or_default());
                nodes.push(word("else"));
                nodes.extend(parts.next().unwrap_or_default());
                nodes.push(word("end"));

                Node::Group(nodes)
            }
            "now" | "current_timestamp" if arguments.iter().all(Vec::is_empty) => word("current_timestamp"),
            "curdate" | "current_date" if arguments.iter().all(Vec::is_empty) => word("current_date"),
            _ => return Err(NotPortable),
        })
    }

    /// A cast, its type written as the target names the nearest one.
    fn cast(self, mut arguments: Vec<Vec<Node>>) -> Result<Node, NotPortable> {
        let argument = arguments.pop().filter(|_| arguments.is_empty()).ok_or(NotPortable)?;
        let split = argument
            .iter()
            .position(|node| matches!(node, Node::Token(Token::Word(word)) if word.eq_ignore_ascii_case("as")))
            .ok_or(NotPortable)?;
        let (value, type_nodes) = argument.split_at(split);
        let type_name = render(&type_nodes[1..], self.source).to_lowercase();
        let kind = match self.source {
            Family::Mysql
                if ["signed", "unsigned", "signed integer", "unsigned integer"].contains(&type_name.as_str()) =>
            {
                Kind::BigInt
            }
            Family::Mysql if type_name.starts_with("char") => Kind::Text,
            Family::Mysql => mysql_kind(&type_name),
            Family::Postgres => postgres_kind(&type_name),
            Family::Sqlite => sqlite_kind(&type_name),
        };
        let target_type = cast_name(&kind, self.target).ok_or(NotPortable)?;
        let mut nodes = self.nodes(value.to_vec())?;

        nodes.push(word("as"));
        nodes.push(word(&target_type));

        Ok(Node::Call {
            name: "cast".to_owned(),
            arguments: nodes,
        })
    }
}

fn word(text: &str) -> Node {
    Node::Token(Token::Word(text.to_owned()))
}

fn is_literal(node: &Node) -> bool {
    match node {
        Node::Token(Token::Text(_) | Token::Number(_)) => true,
        Node::Group(nodes) => matches!(nodes.as_slice(), [only] if is_literal(only)),
        _ => false,
    }
}

/// PostgreSQL's comparison to the items of an array, after its operator: whether it is `all` rather than `any`, what
/// it encloses, and how many nodes it takes.
fn comparison_list(nodes: &[Node]) -> Option<(bool, Vec<Node>, usize)> {
    match nodes {
        [Node::Call { name, arguments }, ..] if name.eq_ignore_ascii_case("any") => Some((false, arguments.clone(), 1)),
        [Node::Token(Token::Word(word)), Node::Group(inner), ..] if word.eq_ignore_ascii_case("all") => {
            Some((true, inner.clone(), 2))
        }
        _ => None,
    }
}

/// The items of PostgreSQL's `(ARRAY[…])::text[]`, as `in` lists them.
fn array_items(mut nodes: Vec<Node>) -> Result<Vec<Node>, NotPortable> {
    loop {
        if let Some(cast) = nodes.iter().position(|node| *node == Node::Token(Token::Symbol("::"))) {
            nodes.truncate(cast);
        }

        match nodes.as_slice() {
            [Node::Group(inner)] => nodes = inner.clone(),
            [Node::Token(Token::Word(array)), Node::Brackets(items)] if array.eq_ignore_ascii_case("array") => {
                return Ok(items.clone());
            }
            _ => return Err(NotPortable),
        }
    }
}

/// The type of a PostgreSQL cast that starts the nodes: how many nodes it takes, and whether dropping it keeps the
/// value, as a cast to a text or to a decimal number does. None when it isn't a type.
fn cast_type(nodes: &[Node]) -> Option<(usize, bool)> {
    let first = match nodes.first()? {
        Node::Token(Token::Word(word) | Token::Quoted(word)) => word.to_lowercase(),
        Node::Call { name, .. } => name.to_lowercase(),
        _ => return None,
    };
    let mut length = 1;

    while let Some(Node::Token(Token::Word(word))) = nodes.get(length) {
        if !TYPE_WORDS.contains(&word.to_lowercase().as_str()) {
            break;
        }

        length += 1;
    }

    if let Some(Node::Group(_)) = nodes.get(length) {
        length += 1;
    }

    if let Some(Node::Brackets(_)) = nodes.get(length) {
        return Some((length + 1, false));
    }

    let droppable = matches!(
        first.as_str(),
        "text" | "character" | "varchar" | "char" | "bpchar" | "name" | "citext" | "numeric" | "decimal"
    );

    Some((length, droppable))
}

/// The arguments of a call, split at its commas.
fn split_arguments(nodes: Vec<Node>) -> Vec<Vec<Node>> {
    if nodes.is_empty() {
        return Vec::new();
    }

    let mut arguments = vec![Vec::new()];

    for node in nodes {
        match node {
            Node::Token(Token::Symbol(",")) => arguments.push(Vec::new()),
            node => arguments.last_mut().expect("one argument at least").push(node),
        }
    }

    arguments
}

fn join_arguments(arguments: Vec<Vec<Node>>) -> Vec<Node> {
    let mut nodes = Vec::new();

    for (position, argument) in arguments.into_iter().enumerate() {
        if position > 0 {
            nodes.push(Node::Token(Token::Symbol(",")));
        }

        nodes.extend(argument);
    }

    nodes
}

/// The type a cast of the target names for what the column holds.
fn cast_name(kind: &Kind, target: Family) -> Option<String> {
    Some(match (target, kind) {
        (Family::Mysql, Kind::SmallInt | Kind::Integer | Kind::BigInt) => "signed".into(),
        (Family::Mysql, Kind::UnsignedBigInt) => "unsigned".into(),
        (Family::Mysql, Kind::Char(_) | Kind::Varchar(_) | Kind::Text) => "char".into(),
        (Family::Mysql, Kind::Decimal(Some((precision, scale)))) => format!("decimal({precision},{scale})"),
        (Family::Mysql, Kind::Decimal(None)) => "decimal(65,30)".into(),
        (Family::Mysql, Kind::Float | Kind::Double) => "double".into(),
        (Family::Mysql, Kind::DateTime | Kind::TimestampTz) => "datetime".into(),
        (Family::Postgres, Kind::Boolean) => "boolean".into(),
        (Family::Postgres, Kind::SmallInt) => "smallint".into(),
        (Family::Postgres, Kind::Integer) => "integer".into(),
        (Family::Postgres, Kind::BigInt | Kind::UnsignedBigInt) => "bigint".into(),
        (Family::Postgres, Kind::Char(_) | Kind::Varchar(_) | Kind::Text) => "text".into(),
        (Family::Postgres, Kind::Decimal(Some((precision, scale)))) => format!("numeric({precision},{scale})"),
        (Family::Postgres, Kind::Decimal(None)) => "numeric".into(),
        (Family::Postgres, Kind::Float) => "real".into(),
        (Family::Postgres, Kind::Double) => "double precision".into(),
        (Family::Postgres, Kind::DateTime) => "timestamp".into(),
        (Family::Postgres, Kind::TimestampTz) => "timestamptz".into(),
        (Family::Postgres, Kind::Json) => "jsonb".into(),
        (Family::Sqlite, Kind::SmallInt | Kind::Integer | Kind::BigInt | Kind::UnsignedBigInt) => "integer".into(),
        (Family::Sqlite, Kind::Char(_) | Kind::Varchar(_) | Kind::Text) => "text".into(),
        (Family::Sqlite, Kind::Decimal(_)) => "numeric".into(),
        (Family::Sqlite, Kind::Float | Kind::Double) => "real".into(),
        (Family::Mysql | Family::Postgres, Kind::Date) => "date".into(),
        (Family::Mysql | Family::Postgres, Kind::Time) => "time".into(),
        (Family::Mysql, Kind::Json) => "json".into(),
        _ => return None,
    })
}

fn render(nodes: &[Node], target: Family) -> String {
    let mut sql = String::new();
    let mut previous: Option<&Node> = None;

    for node in nodes {
        let glued = matches!(node, Node::Token(Token::Symbol("," | ".")))
            || matches!(previous, None | Some(Node::Token(Token::Symbol("."))));

        if !glued {
            sql.push(' ');
        }

        match node {
            Node::Token(Token::Word(word)) => sql.push_str(word),
            Node::Token(Token::Quoted(name)) => sql.push_str(&quote(target, name)),
            Node::Token(Token::Text(text)) => sql.push_str(&literal(target, text)),
            Node::Token(Token::Number(number)) => sql.push_str(number),
            Node::Token(Token::Symbol(symbol)) => sql.push_str(symbol),
            Node::Token(Token::Prefix(prefix)) => sql.push_str(prefix),
            Node::Group(nodes) => sql.push_str(&format!("({})", render(nodes, target))),
            Node::Brackets(nodes) => sql.push_str(&format!("[{}]", render(nodes, target))),
            Node::Call { name, arguments } => sql.push_str(&format!("{name}({})", render(arguments, target))),
        }

        previous = Some(node);
    }

    sql
}

/// The labels of a MySQL enum type, such as `enum('draft','sent')`.
pub fn mysql_enum_labels(native: &str) -> Vec<String> {
    let lower = native.trim_start().to_lowercase();

    if !lower.starts_with("enum") {
        return Vec::new();
    }

    tokenize(native, Family::Mysql)
        .map(|tokens| {
            tokens
                .into_iter()
                .filter_map(|spanned| match spanned.token {
                    Token::Text(label) => Some(label),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translate(source: Family, target: Family, sql: &str) -> Result<String, NotPortable> {
        Translator::new(source, target).translate(sql)
    }

    #[test]
    fn a_postgres_expression_loses_its_casts_and_keeps_its_concatenation() {
        assert_eq!(
            translate(
                Family::Postgres,
                Family::Mysql,
                "(((first_name)::text || ' '::text) || (last_name)::text)"
            ),
            Ok("(((`first_name`) || ' ') || (`last_name`))".to_owned())
        );
        assert_eq!(
            translate(Family::Postgres, Family::Sqlite, "(price * (qty)::numeric)"),
            Ok("(\"price\" * (\"qty\"))".to_owned())
        );
        assert_eq!(
            translate(
                Family::Postgres,
                Family::Mysql,
                "((price < (1000)::numeric) AND ((first_name)::text <> 'it''s'::text))"
            ),
            Ok("((`price` < (1000)) and ((`first_name`) <> 'it''s'))".to_owned())
        );
        assert_eq!(
            translate(Family::Postgres, Family::Sqlite, "(born > '2000-01-01'::date)"),
            Ok("(\"born\" > '2000-01-01')".to_owned())
        );
    }

    #[test]
    fn an_array_comparison_becomes_a_list() {
        assert_eq!(
            translate(
                Family::Postgres,
                Family::Mysql,
                "((status)::text = ANY ((ARRAY['draft'::character varying, 'sent'::character varying])::text[]))"
            ),
            Ok("((`status`) in ('draft', 'sent'))".to_owned())
        );
    }

    #[test]
    fn a_mysql_expression_loses_its_character_sets_and_its_functions() {
        assert_eq!(
            translate(
                Family::Mysql,
                Family::Postgres,
                "concat(`first_name`,_latin1' ',`last_name`)"
            ),
            Ok("((\"first_name\") || (' ') || (\"last_name\"))".to_owned())
        );
        assert_eq!(
            translate(Family::Mysql, Family::Sqlite, "if((`qty` > 10),_utf8mb4'bulk','unit')"),
            Ok("(case when (\"qty\" > 10) then 'bulk' else 'unit' end)".to_owned())
        );
        assert_eq!(
            translate(
                Family::Mysql,
                Family::Postgres,
                "select `p`.`id` AS `id`,ucase(`p`.`last_name`) AS `up` from `people` `p` where (`p`.`qty` > 5)"
            ),
            Ok(
                "select \"p\".\"id\" as \"id\", upper(\"p\".\"last_name\") as \"up\" from \"people\" \"p\" \
                 where (\"p\".\"qty\" > 5)"
                    .to_owned()
            )
        );
        assert_eq!(
            translate(Family::Mysql, Family::Postgres, "cast(`price` as signed)"),
            Ok("cast(\"price\" as bigint)".to_owned())
        );
    }

    #[test]
    fn what_would_compute_another_value_is_refused() {
        assert_eq!(translate(Family::Postgres, Family::Mysql, "(a / b)"), Err(NotPortable));
        assert_eq!(translate(Family::Postgres, Family::Sqlite, "(a / b)"), Err(NotPortable));
        assert_eq!(
            translate(Family::Mysql, Family::Sqlite, "length(`name`)"),
            Err(NotPortable)
        );
        assert_eq!(
            translate(Family::Sqlite, Family::Mysql, "strftime('%Y', born)"),
            Err(NotPortable)
        );
        assert_eq!(
            translate(Family::Postgres, Family::Mysql, "(created_at)::date"),
            Err(NotPortable)
        );
        assert_eq!(translate(Family::Postgres, Family::Mysql, "E'a\\nb'"), Err(NotPortable));
        assert_eq!(
            translate(Family::Sqlite, Family::Postgres, "a == 1"),
            Ok("\"a\" = 1".to_owned())
        );
        assert_eq!(
            translate(Family::Sqlite, Family::Mysql, "length(name) > 2"),
            Ok("char_length(`name`) > 2".to_owned())
        );
    }

    #[test]
    fn an_expression_names_its_columns_only() {
        assert_eq!(
            names("lower((email)::text)", Family::Postgres),
            Ok(vec!["email".to_owned()])
        );
        assert_eq!(
            names("(t.\"Nick\" || 'x'::text) collate \"C\"", Family::Postgres),
            Ok(vec!["Nick".to_owned()])
        );
        assert_eq!(
            names("cast(`code` as char(10))", Family::Mysql),
            Ok(vec!["code".to_owned()])
        );
    }

    #[test]
    fn the_labels_of_a_mysql_enum_are_read() {
        assert_eq!(mysql_enum_labels("enum('draft','it''s')"), ["draft", "it's"]);
        assert!(mysql_enum_labels("varchar(20)").is_empty());
    }
}
