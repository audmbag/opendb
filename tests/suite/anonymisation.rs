use app::cloning::connection::Database;
use app::models::{ConnectionSettings, Driver, DriverConfig, User};
use app::ssh::Tunnels;
use laravel::db::sqlx::{self, Row};
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::Value;

fn sqlite(prefix: &str) -> ConnectionSettings {
    ConnectionSettings {
        driver: Driver::Sqlite,
        host: None,
        port: None,
        username: None,
        password: None,
        database: std::env::temp_dir()
            .join(format!(
                "{prefix}_{}.sqlite",
                laravel::str::ulid().to_string().to_lowercase()
            ))
            .to_string_lossy()
            .into_owned(),
        ssh: None,
        trusted_host_key: None,
    }
}

async fn open(settings: &ConnectionSettings, create: bool) -> laravel::Result<Database> {
    let tunnels = laravel::resolve::<Tunnels>().await?;

    Database::open(settings, &tunnels, create)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))
}

/// A shop whose customers hold personal data.
async fn shop() -> laravel::Result<ConnectionSettings> {
    let settings = sqlite("customers");
    let mut database = open(&settings, true).await?;

    for statement in [
        "create table customers (id integer primary key autoincrement, email varchar(255) not null, \
         name varchar(100) not null, phone varchar(20), balance numeric(10,2) not null default 0, \
         born_on date, note text)",
        "create unique index customers_email_unique on customers (email)",
        "create table orders (id integer primary key autoincrement, customer_id integer not null, \
         reference varchar(20) not null, foreign key (customer_id) references customers (id))",
        "insert into customers (email, name, phone, balance, born_on, note) values \
         ('obrien@example.com', 'O''Brien', '06-12-34-56-78', 12.50, '1990-05-17', 'VIP'), \
         ('zoe@example.com', 'Zoé', null, 0, null, null)",
        "insert into orders (customer_id, reference) values (1, 'A-1'), (2, 'B-2')",
    ] {
        database.execute(statement).await?;
    }

    database.close().await;

    Ok(settings)
}

async fn project_on(source: &ConnectionSettings) -> laravel::Result<DriverConfig> {
    create!(DriverConfig::factory() {
        driver_id: Driver::Sqlite,
        host: None::<String>,
        port: None::<String>,
        username: None::<String>,
        password: None::<String>,
        database: source.database.clone(),
    })
    .await
}

async fn rows(settings: &ConnectionSettings, sql: &str) -> laravel::Result<Vec<Vec<Option<String>>>> {
    let Database::Sqlite(mut connection) = open(settings, false).await? else {
        unreachable!("the tests clone into SQLite");
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_all(&mut connection)
        .await?
        .iter()
        .map(|row| {
            (0..row.len())
                .map(|index| row.try_get::<Option<String>, _>(index))
                .collect()
        })
        .collect::<Result<Vec<_>, _>>()?;

    Ok(rows)
}

fn column<'a>(proposal: &'a Value, table: &str, column: &str) -> &'a Value {
    proposal["data"]["tables"]
        .as_array()
        .and_then(|tables| tables.iter().find(|candidate| candidate["name"] == table))
        .and_then(|table| table["columns"].as_array())
        .and_then(|columns| columns.iter().find(|candidate| candidate["name"] == column))
        .unwrap_or_else(|| panic!("{table}.{column} is proposed"))
}

#[laravel::test]
async fn the_personal_data_of_the_source_is_recognized(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let source = shop().await?;
    let config = project_on(&source).await?;
    let response = app
        .get(format!("/projects/{}/cloning/anonymisation", config.project_id))
        .acting_as(&user)
        .await;

    response.assert_ok();

    let proposal = response.json();
    let email = column(&proposal, "customers", "email");
    let name = column(&proposal, "customers", "name");
    let id = column(&proposal, "customers", "id");
    let customer = column(&proposal, "orders", "customer_id");

    assert_eq!(email["detectedMatcher"]["key"], "email_address");
    assert_eq!(email["strategy"], "fake");
    assert_eq!(email["fakerMethod"], "regexify");
    // A unique column takes no fixed value nor mask, and a NOT NULL one no null.
    assert_eq!(email["options"], json!(["keep", "fake", "hash"]));
    assert_eq!(name["fakerMethod"], "name");
    assert_eq!(name["suggestedFakerMethod"]["fakerMethod"], "name");
    // An integer primary key is remapped, and the foreign keys that reference it follow.
    assert_eq!(id["strategy"], "remapping");
    assert_eq!(id["options"], json!(["keep", "remapping"]));
    assert_eq!(customer["options"], json!(["keep"]));
    assert_eq!(customer["references"], json!({ "table": "customers", "column": "id" }));
    assert_eq!(email["references"], Value::Null);
    assert_eq!(column(&proposal, "customers", "note")["strategy"], "keep");
    assert!(
        proposal["data"]["fakerCatalogs"][email["fakerCatalogKey"].as_str().unwrap()]
            .as_array()
            .is_some_and(|catalog| !catalog.is_empty())
    );

    let _ = std::fs::remove_file(&source.database);

    Ok(())
}

#[laravel::test]
async fn the_clone_holds_the_anonymised_values(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let source = shop().await?;
    let target = sqlite("anonymised");
    let config = project_on(&source).await?;

    app.post(format!("/projects/{}/save-with-cloning", config.project_id))
        .acting_as(&user)
        .json(json!({
            "cloningId": "anonymised",
            "cloningDriverConfig": { "driver_id": "sqlite", "database": target.database, "create_database_if_not_exists": true },
            "anonymisation": {
                "automatic": true,
                "locale": "fr",
                "tables": {
                    "customers": {
                        "email": { "strategy": "hash", "algorithm": "sha256" },
                        "name": { "strategy": "fake", "fakerMethod": "lastName", "fakerArguments": [] },
                        "phone": { "strategy": "mask", "visibleChars": 2, "maskChar": "*", "preserveFormat": true },
                        "balance": { "strategy": "static", "value": "1.5" },
                        "born_on": { "strategy": "fake", "fakerMethod": "date", "fakerArguments": ["Y-m-d", "-18 years"] },
                        "note": { "strategy": "null" },
                        "id": { "strategy": "keep" },
                    },
                    "orders": {
                        "reference": { "strategy": "fake", "fakerMethod": "bothify", "fakerArguments": ["??-####"] },
                    },
                },
            },
        }))
        .await
        .assert_ok()
        .assert_json_path("status", "success");

    let customers = rows(
        &target,
        "select cast(id as text), email, name, phone, cast(balance as text), born_on, note from customers order by id",
    )
    .await?;
    let obrien = &customers[0];
    let zoe = &customers[1];

    assert_eq!(obrien[0].as_deref(), Some("1"));
    assert!(
        obrien[1]
            .as_deref()
            .is_some_and(|email| email.len() == 64 && email != "obrien@example.com")
    );
    assert_ne!(obrien[1], zoe[1]);
    assert!(
        obrien[2]
            .as_deref()
            .is_some_and(|name| !name.is_empty() && name != "O'Brien")
    );
    assert_eq!(obrien[3].as_deref(), Some("06-**-**-**-**"));
    assert_eq!(obrien[4].as_deref(), Some("1.5"));
    assert!(
        obrien[5]
            .as_deref()
            .is_some_and(|date| date.len() == 10 && date != "1990-05-17")
    );
    assert_eq!(obrien[6], None);
    // A null stays null, whatever its transformation.
    assert_eq!(zoe[3], None);
    assert_eq!(zoe[5], None);

    let orders = rows(
        &target,
        "select cast(customer_id as text), reference from orders order by id",
    )
    .await?;

    assert_eq!(orders[0][0].as_deref(), Some("1"));
    assert!(
        orders[0][1]
            .as_deref()
            .is_some_and(|reference| { reference != "A-1" && reference.len() == 7 && reference.as_bytes()[2] == b'-' })
    );

    let _ = std::fs::remove_file(&source.database);
    let _ = std::fs::remove_file(&target.database);

    Ok(())
}

#[laravel::test]
async fn a_transformation_its_column_refuses_stops_the_cloning_before_it_starts(
    app: Application,
) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let source = shop().await?;
    let target = sqlite("refused");
    let config = project_on(&source).await?;
    let clone = |tables: Value| {
        json!({
            "cloningId": "refused",
            "cloningDriverConfig": { "driver_id": "sqlite", "database": target.database, "create_database_if_not_exists": true },
            "anonymisation": { "automatic": true, "locale": "en", "tables": tables },
        })
    };
    let url = format!("/projects/{}/save-with-cloning", config.project_id);

    for (tables, field) in [
        // A fixed value, or a mask, would repeat values in the unique index.
        (
            json!({ "customers": { "email": { "strategy": "static", "value": "x@example.org" } } }),
            "anonymisation.tables.customers.email",
        ),
        (
            json!({ "customers": { "email": { "strategy": "mask", "visibleChars": 1, "maskChar": "*", "preserveFormat": false } } }),
            "anonymisation.tables.customers.email",
        ),
        // A name doesn't fit in a date.
        (
            json!({ "customers": { "born_on": { "strategy": "fake", "fakerMethod": "name" } } }),
            "anonymisation.tables.customers.born_on",
        ),
        (
            json!({ "customers": { "phone": { "strategy": "fake", "fakerMethod": "regexify", "fakerArguments": ["[a-"] } } }),
            "anonymisation.tables.customers.phone",
        ),
        // A first name is of either gender, or of one of them.
        (
            json!({ "customers": { "name": { "strategy": "fake", "fakerMethod": "firstName", "fakerArguments": ["other"] } } }),
            "anonymisation.tables.customers.name",
        ),
        (
            json!({ "customers": { "missing": { "strategy": "null" } } }),
            "anonymisation.tables.customers.missing",
        ),
        // Only a primary key is remapped; a foreign key follows the key it references.
        (
            json!({ "customers": { "email": { "strategy": "remapping" } } }),
            "anonymisation.tables.customers.email",
        ),
        (
            json!({ "orders": { "customer_id": { "strategy": "remapping" } } }),
            "anonymisation.tables.orders.customer_id",
        ),
    ] {
        app.post(&url)
            .acting_as(&user)
            .header("accept", "application/json")
            .json(clone(tables))
            .await
            .assert_unprocessable()
            .assert_invalid(&[field]);
    }

    assert!(!std::path::Path::new(&target.database).exists());

    // Until the automatic anonymisation is loaded, every value is kept.
    app.post(&url)
        .acting_as(&user)
        .json(json!({
            "cloningId": "kept",
            "cloningDriverConfig": { "driver_id": "sqlite", "database": target.database, "create_database_if_not_exists": true },
            "anonymisation": { "automatic": false, "tables": { "customers": { "email": { "strategy": "null" } } } },
        }))
        .await
        .assert_ok();

    assert_eq!(
        rows(&target, "select email from customers order by id").await?[0][0].as_deref(),
        Some("obrien@example.com")
    );

    let _ = std::fs::remove_file(&source.database);
    let _ = std::fs::remove_file(&target.database);

    Ok(())
}

/// A club whose members sponsor each other, hold uuid cards, and whose old ids skip some numbers.
async fn club() -> laravel::Result<ConnectionSettings> {
    let settings = sqlite("club");
    let mut database = open(&settings, true).await?;

    for statement in [
        "create table members (id integer primary key, email varchar(255) not null unique, \
         sponsor_id integer references members (id))",
        "create table cards (id uuid primary key, member_id integer not null references members (id), \
         label varchar(20) not null)",
        "create table visits (member_id integer not null references members (id), \
         card_id uuid references cards (id), day date not null, primary key (member_id, day))",
    ] {
        database.execute(statement).await?;
    }

    for id in 1..=40 {
        // Some numbers are skipped, as after deleted rows.
        let id = id * 3;
        let sponsor = match id > 3 {
            true => (id - 3).to_string(),
            false => "null".into(),
        };

        database
            .execute(&format!(
                "insert into members (id, email, sponsor_id) values ({id}, 'm{id}@example.org', {sponsor})"
            ))
            .await?;
        database
            .execute(&format!(
                "insert into cards (id, member_id, label) values \
                 ('00000000-0000-4000-8000-{id:012}', {id}, 'card {id}')"
            ))
            .await?;
        database
            .execute(&format!(
                "insert into visits (member_id, card_id, day) values \
                 ({id}, '00000000-0000-4000-8000-{id:012}', '2026-12-04')"
            ))
            .await?;
    }

    database.close().await;

    Ok(settings)
}

#[laravel::test]
async fn the_remapped_keys_are_renewed_and_the_foreign_keys_follow_them(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let source = club().await?;
    let target = sqlite("remapped");
    let config = project_on(&source).await?;

    app.post(format!("/projects/{}/save-with-cloning", config.project_id))
        .acting_as(&user)
        .json(json!({
            "cloningId": "remapped",
            "cloningDriverConfig": { "driver_id": "sqlite", "database": target.database, "create_database_if_not_exists": true },
            "anonymisation": {
                "automatic": true,
                "locale": "fr",
                "tables": {
                    "members": { "id": { "strategy": "remapping" } },
                    "cards": { "id": { "strategy": "remapping" } },
                },
            },
        }))
        .await
        .assert_ok()
        .assert_json_path("status", "success");

    let members = "select m.email, s.email from members m left join members s on s.id = m.sponsor_id order by m.email";
    let cards = "select c.label, m.email from cards c join members m on m.id = c.member_id order by c.label";
    let visits = "select m.email, c.label from visits v join members m on m.id = v.member_id \
                  join cards c on c.id = v.card_id order by m.email";

    // Each row keeps its relations, through the new keys.
    for sql in [members, cards, visits] {
        assert_eq!(rows(&target, sql).await?, rows(&source, sql).await?);
    }

    let ids: Vec<i64> = rows(&target, "select cast(id as text) from members order by email")
        .await?
        .into_iter()
        .map(|row| row[0].as_deref().unwrap().parse().unwrap())
        .collect();
    let old_ids: Vec<i64> = rows(&source, "select cast(id as text) from members order by email")
        .await?
        .into_iter()
        .map(|row| row[0].as_deref().unwrap().parse().unwrap())
        .collect();
    let distinct: std::collections::HashSet<i64> = ids.iter().copied().collect();

    // The new keys stay between 1 and the largest old key, without a duplicate.
    assert_eq!(distinct.len(), 40);
    assert!(ids.iter().all(|id| (1..=120).contains(id)));
    assert_ne!(ids, old_ids);

    let uuids = rows(&target, "select id from cards").await?;

    assert!(uuids.iter().all(|row| {
        row[0]
            .as_deref()
            .is_some_and(|uuid| uuid.len() == 36 && &uuid[14..15] == "4" && !uuid.starts_with("00000000-"))
    }));

    let _ = std::fs::remove_file(&source.database);
    let _ = std::fs::remove_file(&target.database);

    Ok(())
}

/// A league of 60 players, each with a unique nickname, badge and alias whatever its case, and a unique number
/// within their team.
async fn league() -> laravel::Result<ConnectionSettings> {
    let settings = sqlite("league");
    let mut database = open(&settings, true).await?;

    for statement in [
        "create table players (id integer primary key, nickname varchar(4) not null unique, \
         team varchar(10) not null, number integer not null, badge integer not null unique, alias varchar(10), \
         unique (team, number))",
        "create unique index players_alias_unique on players (lower(alias))",
        "insert into players (id, nickname, team, number, badge, alias) \
         with recursive n(i) as (select 1 union all select i + 1 from n where i < 60) \
         select i, 'p' || i, 'team' || (i % 2), i, i, 'Alias' || i from n",
    ] {
        database.execute(statement).await?;
    }

    database.close().await;

    Ok(settings)
}

#[laravel::test]
async fn the_fake_values_of_a_unique_index_stay_distinct(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let source = league().await?;
    let target = sqlite("league_clone");
    let config = project_on(&source).await?;

    app.post(format!("/projects/{}/save-with-cloning", config.project_id))
        .acting_as(&user)
        .json(json!({
            "cloningId": "league",
            "cloningDriverConfig": { "driver_id": "sqlite", "database": target.database, "create_database_if_not_exists": true },
            "anonymisation": {
                "automatic": true,
                "locale": "fr",
                "tables": {
                    "players": {
                        // 26 letters for 60 players: the draws run out, then the nicknames are numbered.
                        "nickname": { "strategy": "fake", "fakerMethod": "bothify", "fakerArguments": ["?"] },
                        // 40 numbers for the 30 players of each team.
                        "number": { "strategy": "fake", "fakerMethod": "numberBetween", "fakerArguments": [1, 40] },
                        // The index compares `lower(alias)`.
                        "alias": { "strategy": "fake", "fakerMethod": "bothify", "fakerArguments": ["?"] },
                    },
                },
            },
        }))
        .await
        .assert_ok()
        .assert_json_path("status", "success");

    let players = rows(
        &target,
        "select nickname, team, cast(number as text), alias from players",
    )
    .await?;
    let nicknames: std::collections::HashSet<String> = players
        .iter()
        .map(|row| row[0].clone().unwrap().to_lowercase())
        .collect();
    let numbers: std::collections::HashSet<(String, String)> = players
        .iter()
        .map(|row| (row[1].clone().unwrap(), row[2].clone().unwrap()))
        .collect();

    let aliases: std::collections::HashSet<String> = players
        .iter()
        .map(|row| row[3].clone().unwrap().to_lowercase())
        .collect();

    assert_eq!(players.len(), 60);
    assert_eq!(nicknames.len(), 60);
    assert_eq!(aliases.len(), 60);
    assert!(nicknames.iter().all(|nickname| nickname.chars().count() <= 4));
    assert_eq!(numbers.len(), 60);
    assert!(
        numbers
            .iter()
            .all(|(_, number)| (1..=40).contains(&number.parse::<i64>().unwrap()))
    );

    let _ = std::fs::remove_file(&source.database);
    let _ = std::fs::remove_file(&target.database);

    Ok(())
}

#[laravel::test]
async fn a_unique_index_that_runs_out_of_fake_values_fails_its_table(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let source = league().await?;
    let target = sqlite("league_short");
    let config = project_on(&source).await?;

    let response = app
        .post(format!("/projects/{}/save-with-cloning", config.project_id))
        .acting_as(&user)
        .json(json!({
            "cloningId": "league-short",
            "cloningDriverConfig": { "driver_id": "sqlite", "database": target.database, "create_database_if_not_exists": true },
            "anonymisation": {
                "automatic": true,
                "locale": "en",
                "tables": {
                    // 10 numbers can't number the 30 players of a team.
                    "players": { "number": { "strategy": "fake", "fakerMethod": "numberBetween", "fakerArguments": [1, 10] } },
                },
            },
        }))
        .await;

    response
        .assert_ok()
        .assert_json_path("report.tables.0.status", "failed")
        .assert_json_path_where("report.tables.0.error", |error: String| {
            let error: Value = serde_json::from_str(&error).unwrap();

            error["key"] == "requests.cloning.anonymisation.unique"
                && error["params"]["table"] == "players"
                && error["params"]["column"] == "team, number"
        });

    assert!(rows(&target, "select id from players").await?.is_empty());

    let _ = std::fs::remove_file(&source.database);
    let _ = std::fs::remove_file(&target.database);

    Ok(())
}

#[laravel::test]
async fn a_unique_column_whose_transformation_gives_too_few_values_stops_the_cloning_before_it_starts(
    app: Application,
) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let source = league().await?;
    let target = sqlite("league_narrow");
    let config = project_on(&source).await?;

    let response = app
        .post(format!("/projects/{}/save-with-cloning", config.project_id))
        .acting_as(&user)
        .header("accept", "application/json")
        .json(json!({
            "cloningId": "league-narrow",
            "cloningDriverConfig": { "driver_id": "sqlite", "database": target.database, "create_database_if_not_exists": true },
            "anonymisation": {
                "automatic": true,
                "locale": "en",
                "tables": {
                    // 50 badges can't go to 60 players.
                    "players": { "badge": { "strategy": "fake", "fakerMethod": "numberBetween", "fakerArguments": [1, 50] } },
                },
            },
        }))
        .await;
    let field = "anonymisation.tables.players.badge";

    response.assert_unprocessable().assert_invalid(&[field]);

    let body: Value = serde_json::from_str(&response.text())?;
    let error: Value = serde_json::from_str(body["errors"][field][0].as_str().unwrap_or_default())?;

    assert_eq!(error["key"], "requests.cloning.anonymisation.domain");
    assert_eq!(error["params"]["values"], "50");
    assert_eq!(error["params"]["rows"], 60);
    assert!(!std::path::Path::new(&target.database).exists());

    let _ = std::fs::remove_file(&source.database);

    Ok(())
}

/// A shelf whose keys opendb didn't remap: ULIDs, uuids written in a `char(36)`, a composite key, a reference by its
/// name alone, and comments on books or on reviewers.
async fn shelf() -> laravel::Result<ConnectionSettings> {
    let settings = sqlite("shelf");
    let mut database = open(&settings, true).await?;

    for statement in [
        "create table authors (code char(26) primary key, name varchar(100) not null)",
        "create table books (id char(36) primary key, author_code char(26) not null references authors (code), \
         title varchar(100) not null)",
        "create table copies (book_id char(36) not null references books (id), number integer not null, \
         shelf varchar(10) not null, primary key (book_id, number))",
        "create table reviewers (id integer primary key, email varchar(100) not null)",
        "create table reviews (id integer primary key, book_id char(36) not null, reviewer_id integer not null, \
         stars integer not null)",
        "create table comments (id integer primary key, commentable_type varchar(100) not null, \
         commentable_id varchar(36) not null, body text not null)",
    ] {
        database.execute(statement).await?;
    }

    for number in 1..=30 {
        let author = laravel::str::ulid().to_string();
        let book = format!("00000000-0000-4000-8000-{number:012}");
        let reviewer = number * 2;

        for statement in [
            format!("insert into authors (code, name) values ('{author}', 'Author {number}')"),
            format!("insert into books (id, author_code, title) values ('{book}', '{author}', 'Book {number}')"),
            format!(
                "insert into copies (book_id, number, shelf) values ('{book}', {}, 'A{number}'), ('{book}', {}, 'B{number}')",
                number * 10 + 1,
                number * 10 + 2
            ),
            format!("insert into reviewers (id, email) values ({reviewer}, 'r{number}@example.org')"),
            format!(
                "insert into reviews (book_id, reviewer_id, stars) values ('{book}', {reviewer}, {})",
                number % 5 + 1
            ),
            format!(
                "insert into comments (commentable_type, commentable_id, body) values \
                 ('App\\Models\\Book', '{book}', 'On book {number}'), ('reviewer', '{reviewer}', 'On reviewer {number}')"
            ),
        ] {
            database.execute(&statement).await?;
        }
    }

    database.close().await;

    Ok(settings)
}

#[laravel::test]
async fn the_keys_of_texts_and_their_references_without_foreign_keys_are_remapped(
    app: Application,
) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let source = shelf().await?;
    let target = sqlite("shelf_remapped");
    let config = project_on(&source).await?;
    let proposal = app
        .get(format!("/projects/{}/cloning/anonymisation", config.project_id))
        .acting_as(&user)
        .await
        .assert_ok()
        .json();

    // ULIDs and uuids are remapped by default, a column of a composite key only on demand.
    assert_eq!(column(&proposal, "authors", "code")["strategy"], "remapping");
    assert_eq!(column(&proposal, "books", "id")["strategy"], "remapping");
    assert_eq!(column(&proposal, "copies", "number")["strategy"], "keep");
    assert_eq!(
        column(&proposal, "copies", "number")["options"],
        json!(["keep", "remapping"])
    );
    assert_eq!(
        column(&proposal, "reviews", "book_id")["references"],
        json!({ "table": "books", "column": "id" })
    );
    assert_eq!(column(&proposal, "reviews", "reviewer_id")["options"], json!(["keep"]));
    assert_eq!(
        column(&proposal, "comments", "commentable_id")["morphType"],
        "commentable_type"
    );

    app.post(format!("/projects/{}/save-with-cloning", config.project_id))
        .acting_as(&user)
        .json(json!({
            "cloningId": "shelf",
            "cloningDriverConfig": { "driver_id": "sqlite", "database": target.database, "create_database_if_not_exists": true },
            "anonymisation": {
                "automatic": true,
                "locale": "fr",
                "tables": {
                    "authors": { "code": { "strategy": "remapping" } },
                    "books": { "id": { "strategy": "remapping" } },
                    "copies": { "number": { "strategy": "remapping" } },
                    "reviewers": { "id": { "strategy": "remapping" } },
                },
            },
        }))
        .await
        .assert_ok()
        .assert_json_path("status", "success");

    let books = "select b.title, a.name from books b join authors a on a.code = b.author_code order by b.title";
    let copies = "select b.title, c.shelf from copies c join books b on b.id = c.book_id order by c.shelf";
    let reviews = "select b.title, r.email, cast(v.stars as text) from reviews v join books b on b.id = v.book_id \
                   join reviewers r on r.id = v.reviewer_id order by b.title";
    let comments = "select c.body, coalesce(b.title, r.email) from comments c \
                    left join books b on c.commentable_type = 'App\\Models\\Book' and b.id = c.commentable_id \
                    left join reviewers r on c.commentable_type = 'reviewer' and cast(r.id as text) = c.commentable_id \
                    order by c.body";

    // Each row keeps its relations, through the new keys, whether a foreign key, a name or a type says so.
    for sql in [books, copies, reviews, comments] {
        assert_eq!(rows(&target, sql).await?, rows(&source, sql).await?, "{sql}");
    }

    let codes = rows(&target, "select code from authors order by name").await?;
    let old_codes = rows(&source, "select code from authors order by name").await?;

    for (new, old) in codes.iter().zip(&old_codes) {
        let (new, old) = (new[0].as_deref().unwrap(), old[0].as_deref().unwrap());

        assert_ne!(new, old);
        assert_eq!(new.len(), 26);
        assert!(
            new.chars()
                .all(|character| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(character))
        );
    }

    assert!(rows(&target, "select id from books").await?.iter().all(|row| {
        row[0]
            .as_deref()
            .is_some_and(|uuid| uuid.len() == 36 && &uuid[14..15] == "4" && !uuid.starts_with("00000000-"))
    }));
    let numbers = rows(&target, "select cast(number as text) from copies order by shelf").await?;

    // The numbers of the copies are drawn again within their range, and the copies of a book stay distinct.
    assert_ne!(
        numbers,
        rows(&source, "select cast(number as text) from copies order by shelf").await?
    );
    assert!(numbers.iter().all(|row| {
        row[0]
            .as_deref()
            .and_then(|number| number.parse::<i64>().ok())
            .is_some_and(|number| (1..=302).contains(&number))
    }));

    let _ = std::fs::remove_file(&source.database);
    let _ = std::fs::remove_file(&target.database);

    Ok(())
}
