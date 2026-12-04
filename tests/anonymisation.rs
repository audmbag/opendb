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
    let user = User::factory().create().await?;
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
    let user = User::factory().create().await?;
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
    let user = User::factory().create().await?;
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
    let user = User::factory().create().await?;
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

/// A league of 60 players, each with a unique nickname and a unique number within their team.
async fn league() -> laravel::Result<ConnectionSettings> {
    let settings = sqlite("league");
    let mut database = open(&settings, true).await?;

    for statement in [
        "create table players (id integer primary key, nickname varchar(4) not null unique, \
         team varchar(10) not null, number integer not null, unique (team, number))",
        "insert into players (id, nickname, team, number) \
         with recursive n(i) as (select 1 union all select i + 1 from n where i < 60) \
         select i, 'p' || i, 'team' || (i % 2), i from n",
    ] {
        database.execute(statement).await?;
    }

    database.close().await;

    Ok(settings)
}

#[laravel::test]
async fn the_fake_values_of_a_unique_index_stay_distinct(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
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
                    },
                },
            },
        }))
        .await
        .assert_ok()
        .assert_json_path("status", "success");

    let players = rows(&target, "select nickname, team, cast(number as text) from players").await?;
    let nicknames: std::collections::HashSet<String> = players
        .iter()
        .map(|row| row[0].clone().unwrap().to_lowercase())
        .collect();
    let numbers: std::collections::HashSet<(String, String)> = players
        .iter()
        .map(|row| (row[1].clone().unwrap(), row[2].clone().unwrap()))
        .collect();

    assert_eq!(players.len(), 60);
    assert_eq!(nicknames.len(), 60);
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
    let user = User::factory().create().await?;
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
