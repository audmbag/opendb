use app::cloning::anonymisation::AnonymisationRequest;
use app::cloning::connection::Database;
use app::cloning::progress::CloningProgress;
use app::cloning::schema::{DatabaseSchema, Family};
use app::cloning::{CloningOptions, CloningRequest, CloningStatus, TableStatus, clone_database};
use app::models::{ConnectionSettings, Driver, DriverConfig, Project, ProjectStatus, User};
use app::ssh::Tunnels;
use laravel::db::sqlx::{self, Row};
use laravel::model::create;
use laravel::testing::prelude::*;

/// The servers of the cloning tests, started apart: `docker run` of MySQL 8 on 53306, MariaDB on 53307 and
/// PostgreSQL 16 on 55432, their password `secret`. `ODBR_MYSQL_PORT` points to another MySQL server, such as a
/// MySQL 5.7 on 53308.
fn server(driver: Driver, database: &str) -> ConnectionSettings {
    let mysql_port = std::env::var("ODBR_MYSQL_PORT").unwrap_or_else(|_| "53306".to_owned());
    let (port, username) = match driver {
        Driver::Mysql => (mysql_port.as_str(), "root"),
        Driver::Mariadb => ("53307", "root"),
        Driver::Pgsql => ("55432", "postgres"),
        Driver::Sqlite => {
            return ConnectionSettings {
                driver,
                host: None,
                port: None,
                username: None,
                password: None,
                database: std::env::temp_dir()
                    .join(format!("{database}.sqlite"))
                    .to_string_lossy()
                    .into_owned(),
                ssh: None,
                trusted_host_key: None,
            };
        }
    };

    ConnectionSettings {
        driver,
        host: Some("127.0.0.1".to_owned()),
        port: Some(port.to_owned()),
        username: Some(username.to_owned()),
        password: Some("secret".to_owned()),
        database: database.to_owned(),
        ssh: None,
        trusted_host_key: None,
    }
}

/// Whether the MySQL server of the tests is older than 8.0.13, such as a MySQL 5.7: it has no SRID on a column, no
/// index on an expression and no default on a text.
async fn older_mysql() -> laravel::Result<bool> {
    let database = open(&server(Driver::Mysql, "information_schema"), false).await?;
    let older = !database.takes_text_defaults();

    database.close().await;

    Ok(older)
}

fn unique_name(prefix: &str) -> String {
    format!("{prefix}_{}", laravel::str::ulid().to_string().to_lowercase())
}

/// The shop of each engine, written as an application of that engine would: the same tables, columns and rows.
fn shop_statements(driver: Driver) -> Vec<String> {
    let mut statements: Vec<String> = match driver {
        Driver::Mysql | Driver::Mariadb => vec![
            "create table users (id bigint unsigned auto_increment primary key, email varchar(255) not null, \
             name varchar(100) not null default 'anon', active tinyint(1) not null default 1, \
             balance decimal(10,2) not null default 0.00, bio text null, avatar blob null, settings json null, \
             born_on date null, created_at timestamp null default current_timestamp, \
             unique key users_email_unique (email))"
                .into(),
            "create table posts (id bigint unsigned auto_increment primary key, user_id bigint unsigned not null, \
             title varchar(200) not null, published_at datetime null, index posts_title_index (title), \
             constraint posts_user_id_foreign foreign key (user_id) references users (id) on delete cascade)"
                .into(),
            "create table tags (id int auto_increment primary key, label varchar(50) not null)".into(),
            "create table post_tag (post_id bigint unsigned not null, tag_id int not null, \
             primary key (post_id, tag_id), \
             constraint post_tag_post_id_foreign foreign key (post_id) references posts (id), \
             constraint post_tag_tag_id_foreign foreign key (tag_id) references tags (id))"
                .into(),
            "insert into users (email, name, active, balance, bio, avatar, settings, born_on, created_at) values \
             ('obrien@example.com', 'O''Brien', 1, 12.50, 'Line one\nline two', x'00ff10', '{\"theme\": \"dark\"}', \
             '1990-05-17', '2024-01-02 03:04:05'), \
             ('zoe@example.com', 'Zoé', 0, 0, null, null, null, null, '2024-02-03 04:05:06'), \
             ('ann@example.com', 'Ann', 1, 99.99, '', null, '[1, 2]', '2000-01-01', '2024-03-04 05:06:07')"
                .into(),
        ],
        Driver::Pgsql => vec![
            "create table users (id bigserial primary key, email varchar(255) not null, \
             name varchar(100) not null default 'anon', active boolean not null default true, \
             balance numeric(10,2) not null default 0, bio text, avatar bytea, settings jsonb, born_on date, \
             created_at timestamp(0) without time zone default current_timestamp)"
                .into(),
            "create unique index users_email_unique on users (email)".into(),
            "create table posts (id bigint generated by default as identity primary key, user_id bigint not null, \
             title varchar(200) not null, published_at timestamp with time zone, \
             constraint posts_user_id_foreign foreign key (user_id) references users (id) on delete cascade)"
                .into(),
            "create index posts_title_index on posts (title)".into(),
            "create table tags (id serial primary key, label varchar(50) not null)".into(),
            "create table post_tag (post_id bigint not null references posts (id), \
             tag_id integer not null references tags (id), primary key (post_id, tag_id))"
                .into(),
            "insert into users (email, name, active, balance, bio, avatar, settings, born_on, created_at) values \
             ('obrien@example.com', 'O''Brien', true, 12.50, E'Line one\\nline two', '\\x00ff10', \
             '{\"theme\": \"dark\"}', '1990-05-17', '2024-01-02 03:04:05'), \
             ('zoe@example.com', 'Zoé', false, 0, null, null, null, null, '2024-02-03 04:05:06'), \
             ('ann@example.com', 'Ann', true, 99.99, '', null, '[1, 2]', '2000-01-01', '2024-03-04 05:06:07')"
                .into(),
        ],
        Driver::Sqlite => vec![
            "create table users (id integer primary key autoincrement, email varchar not null, \
             name varchar not null default 'anon', active tinyint(1) not null default '1', \
             balance numeric not null default '0', bio text, avatar blob, settings text, born_on date, \
             created_at datetime default CURRENT_TIMESTAMP)"
                .into(),
            "create unique index users_email_unique on users (email)".into(),
            "create table posts (id integer primary key autoincrement, user_id integer not null, \
             title varchar not null, published_at datetime, \
             foreign key (user_id) references users (id) on delete cascade)"
                .into(),
            "create index posts_title_index on posts (title)".into(),
            "create table tags (id integer primary key autoincrement, label varchar not null)".into(),
            "create table post_tag (post_id integer not null, tag_id integer not null, primary key (post_id, tag_id), \
             foreign key (post_id) references posts (id), foreign key (tag_id) references tags (id))"
                .into(),
            "insert into users (email, name, active, balance, bio, avatar, settings, born_on, created_at) values \
             ('obrien@example.com', 'O''Brien', 1, 12.50, 'Line one' || char(10) || 'line two', x'00ff10', \
             '{\"theme\": \"dark\"}', '1990-05-17', '2024-01-02 03:04:05'), \
             ('zoe@example.com', 'Zoé', 0, 0, null, null, null, null, '2024-02-03 04:05:06'), \
             ('ann@example.com', 'Ann', 1, 99.99, '', null, '[1, 2]', '2000-01-01', '2024-03-04 05:06:07')"
                .into(),
        ],
    };

    // More posts than one batch holds.
    let posts: Vec<String> = (1..=2500)
        .map(|number| format!("({}, 'Post {number}', null)", number % 3 + 1))
        .collect();

    statements.push(format!(
        "insert into posts (user_id, title, published_at) values {}",
        posts.join(", ")
    ));
    statements.push("insert into tags (label) values ('rust'), ('sql')".into());
    statements.push("insert into post_tag (post_id, tag_id) values (1, 1), (1, 2), (2, 1)".into());

    statements
}

async fn open(settings: &ConnectionSettings, create: bool) -> laravel::Result<Database> {
    let tunnels = laravel::resolve::<Tunnels>().await?;

    if create {
        app::cloning::connection::create_database(settings, &tunnels)
            .await
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
    }

    Database::open(settings, &tunnels, create)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))
}

async fn shop(driver: Driver) -> laravel::Result<ConnectionSettings> {
    let settings = server(driver, &unique_name("shop"));
    let mut database = open(&settings, true).await?;

    for statement in shop_statements(driver) {
        database.execute(&statement).await?;
    }

    database.close().await;

    Ok(settings)
}

/// Drop a database the test made.
async fn drop_database(settings: &ConnectionSettings) {
    if settings.driver == Driver::Sqlite {
        let _ = std::fs::remove_file(&settings.database);
        return;
    }

    let server = ConnectionSettings {
        database: match settings.driver {
            Driver::Pgsql => "postgres".to_owned(),
            _ => "mysql".to_owned(),
        },
        ..settings.clone()
    };

    if let Ok(mut database) = open(&server, false).await {
        let name = app::cloning::connection::quote(Family::of(settings.driver), &settings.database);
        let _ = database.execute(&format!("drop database {name}")).await;
        database.close().await;
    }
}

/// The rows of a query, each value as text.
async fn texts(database: &mut Database, sql: &str) -> laravel::Result<Vec<Vec<Option<String>>>> {
    let sql = sqlx::AssertSqlSafe(sql.to_owned());

    macro_rules! fetch {
        ($connection:expr) => {{
            sqlx::query(sql)
                .fetch_all($connection)
                .await?
                .iter()
                .map(|row| {
                    (0..row.len())
                        .map(|index| row.try_get::<Option<String>, _>(index))
                        .collect()
                })
                .collect::<Result<Vec<_>, _>>()?
        }};
    }

    Ok(match database {
        Database::Mysql { connection, .. } => fetch!(&mut *connection),
        Database::Postgres(connection) => fetch!(&mut *connection),
        Database::Sqlite(connection) => fetch!(&mut *connection),
    })
}

fn as_text(family: Family, expression: &str) -> String {
    match family {
        Family::Mysql => format!("cast({expression} as char)"),
        Family::Postgres => format!("{expression}::text"),
        Family::Sqlite => format!("cast({expression} as text)"),
    }
}

/// The users of the clone, their values written alike whatever the engine.
async fn users(database: &mut Database) -> laravel::Result<Vec<Vec<String>>> {
    let family = database.family();
    let hex = match family {
        Family::Postgres => "encode(avatar, 'hex')".to_owned(),
        _ => "lower(hex(avatar))".to_owned(),
    };
    let columns = [
        "email",
        "name",
        "active",
        "balance",
        "bio",
        "settings",
        "born_on",
        "created_at",
        &hex,
    ]
    .iter()
    .map(|column| as_text(family, column))
    .collect::<Vec<_>>()
    .join(", ");
    let rows = texts(database, &format!("select {columns} from users order by email")).await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .enumerate()
                .map(|(index, value)| {
                    let value = value.unwrap_or_else(|| "null".to_owned());

                    match index {
                        2 => match value.as_str() {
                            "true" | "1" => "1".to_owned(),
                            _ => "0".to_owned(),
                        },
                        3 => format!("{:.2}", value.parse::<f64>().unwrap_or(f64::NAN)),
                        5 if value != "null" => serde_json::from_str::<serde_json::Value>(&value)
                            .map(|json| json.to_string())
                            .unwrap_or(value),
                        7 => value.chars().take(19).collect(),
                        8 if value.is_empty() => "null".to_owned(),
                        _ => value,
                    }
                })
                .collect()
        })
        .collect())
}

fn expected_users() -> Vec<Vec<String>> {
    let row = |values: [&str; 9]| values.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>();

    vec![
        row([
            "ann@example.com",
            "Ann",
            "1",
            "99.99",
            "",
            "[1,2]",
            "2000-01-01",
            "2024-03-04 05:06:07",
            "null",
        ]),
        row([
            "obrien@example.com",
            "O'Brien",
            "1",
            "12.50",
            "Line one\nline two",
            "{\"theme\":\"dark\"}",
            "1990-05-17",
            "2024-01-02 03:04:05",
            "00ff10",
        ]),
        row([
            "zoe@example.com",
            "Zoé",
            "0",
            "0.00",
            "null",
            "null",
            "null",
            "2024-02-03 04:05:06",
            "null",
        ]),
    ]
}

async fn count(database: &mut Database, table: &str) -> laravel::Result<i64> {
    Ok(database.count(table).await?)
}

/// Clone the shop of `source` into a new database of `target`, then check its rows, keys, indexes and defaults.
async fn clone_and_check(source: Driver, target: Driver) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let source_settings = shop(source).await?;
    let target_settings = server(target, &unique_name("clone"));
    let request = CloningRequest {
        source: source_settings.clone(),
        target: target_settings.clone(),
        create_database: true,
        options: CloningOptions::default(),
        excluded: Vec::new(),
        anonymisation: None,
    };

    let report = clone_database(&request, &tunnels, &CloningProgress::detached()).await;
    let checked = async {
        let report = report.map_err(|error| laravel::Error::msg(error.to_string()))?;
        let pair = format!("{source:?} → {target:?}");
        // MySQL before 8.0.13 takes no default on a text: the copy goes on without it.
        let only_text_defaults_skipped = report.status == CloningStatus::Warning
            && report
                .warnings
                .iter()
                .all(|warning| warning.contains("cloning.warnings.default_skipped"));

        assert!(
            report.status == CloningStatus::Success || only_text_defaults_skipped,
            "{pair}: {report:#?}"
        );
        assert_eq!(report.total_rows, 3 + 2500 + 2 + 3, "{pair}");
        assert!(
            report
                .tables
                .iter()
                .all(|table| table.status == TableStatus::Transferred),
            "{pair}"
        );

        let mut clone = open(&target_settings, false).await?;

        assert_eq!(users(&mut clone).await?, expected_users(), "{pair}");
        assert_eq!(count(&mut clone, "posts").await?, 2500, "{pair}");
        assert_eq!(count(&mut clone, "post_tag").await?, 3, "{pair}");

        let schema = DatabaseSchema::read(&mut clone).await?;
        let table = |name: &str| schema.table(name).unwrap_or_else(|| panic!("{pair}: {name} is cloned"));

        assert_eq!(table("posts").foreign_keys.len(), 1, "{pair}");
        assert_eq!(
            table("posts").foreign_keys[0].on_delete.as_deref(),
            Some("CASCADE"),
            "{pair}"
        );
        assert_eq!(table("post_tag").foreign_keys.len(), 2, "{pair}");
        assert_eq!(table("post_tag").primary_key, ["post_id", "tag_id"], "{pair}");
        assert!(
            table("users")
                .indexes
                .iter()
                .any(|index| index.unique && index.columns == ["email"]),
            "{pair}: {:?}",
            table("users").indexes
        );
        assert!(
            table("posts").indexes.iter().any(|index| index.columns == ["title"]),
            "{pair}: {:?}",
            table("posts").indexes
        );

        // The keys go on from the copied rows, and the defaults fill what an insert leaves out.
        clone.execute("insert into tags (label) values ('new')").await?;
        clone
            .execute("insert into users (email) values ('new@example.com')")
            .await?;

        let family = clone.family();
        let tag = texts(
            &mut clone,
            &format!("select {} from tags where label = 'new'", as_text(family, "id")),
        )
        .await?;
        let user = texts(
            &mut clone,
            &format!(
                "select {}, {} from users where email = 'new@example.com'",
                as_text(family, "name"),
                as_text(family, "active")
            ),
        )
        .await?;

        assert_eq!(tag, [[Some("3".to_owned())]], "{pair}");
        assert_eq!(user[0][0].as_deref(), Some("anon"), "{pair}");
        assert!(matches!(user[0][1].as_deref(), Some("1" | "true")), "{pair}: {user:?}");

        clone.close().await;

        Ok::<_, laravel::Error>(())
    }
    .await;

    drop_database(&source_settings).await;
    drop_database(&target_settings).await;

    checked
}

#[laravel::test]
async fn a_sqlite_database_is_cloned_into_sqlite(_app: Application) -> laravel::Result<()> {
    clone_and_check(Driver::Sqlite, Driver::Sqlite).await
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers described above `server`"]
async fn each_engine_is_cloned_into_each_engine(_app: Application) -> laravel::Result<()> {
    let drivers = [Driver::Mysql, Driver::Mariadb, Driver::Pgsql, Driver::Sqlite];

    for source in drivers {
        for target in drivers {
            println!("{source:?} → {target:?}");
            clone_and_check(source, target).await?;
        }
    }

    Ok(())
}

/// Clone the shop with its keys remapped, then check that each row keeps its relations.
async fn remap_and_check(source: Driver, target: Driver) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let source_settings = shop(source).await?;
    let target_settings = server(target, &unique_name("remapped"));
    let remapped = serde_json::json!({ "id": { "strategy": "remapping" } });
    let request = CloningRequest {
        source: source_settings.clone(),
        target: target_settings.clone(),
        create_database: true,
        options: CloningOptions::default(),
        excluded: Vec::new(),
        anonymisation: Some(AnonymisationRequest {
            tables: ["users", "posts", "tags"]
                .into_iter()
                .map(|table| (table.to_owned(), serde_json::from_value(remapped.clone()).unwrap()))
                .collect(),
            ..AnonymisationRequest::default()
        }),
    };

    let report = clone_database(&request, &tunnels, &CloningProgress::detached()).await;
    let checked = async {
        let report = report.map_err(|error| laravel::Error::msg(error.to_string()))?;
        let pair = format!("{source:?} → {target:?}");

        assert_eq!(report.status, CloningStatus::Success, "{pair}: {report:#?}");

        let mut original = open(&source_settings, false).await?;
        let mut clone = open(&target_settings, false).await?;

        for sql in [
            "select u.email, p.title from posts p join users u on u.id = p.user_id order by p.title",
            "select p.title, t.label from post_tag pt join posts p on p.id = pt.post_id \
             join tags t on t.id = pt.tag_id order by p.title, t.label",
        ] {
            assert_eq!(
                texts(&mut clone, sql).await?,
                texts(&mut original, sql).await?,
                "{pair}: {sql}"
            );
        }

        let ids = |family| format!("select {} from posts order by title", as_text(family, "id"));
        let (new_sql, old_sql) = (ids(clone.family()), ids(original.family()));
        let new_ids = texts(&mut clone, &new_sql).await?;

        assert_ne!(new_ids, texts(&mut original, &old_sql).await?, "{pair}");
        assert!(
            new_ids.iter().all(|row| row[0]
                .as_deref()
                .and_then(|id| id.parse::<i64>().ok())
                .is_some_and(|id| (1..=2500).contains(&id))),
            "{pair}"
        );

        // The sequence goes on after the new keys.
        clone.execute("insert into tags (label) values ('new')").await?;

        original.close().await;
        clone.close().await;

        Ok::<(), laravel::Error>(())
    }
    .await;

    drop_database(&source_settings).await;
    drop_database(&target_settings).await;

    checked
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers described above `server`"]
async fn each_engine_remaps_its_keys_into_each_engine(_app: Application) -> laravel::Result<()> {
    let drivers = [Driver::Mysql, Driver::Mariadb, Driver::Pgsql, Driver::Sqlite];

    for source in drivers {
        for target in drivers {
            println!("{source:?} → {target:?}");
            remap_and_check(source, target).await?;
        }
    }

    Ok(())
}

/// A ledger of each engine, with what each engine writes in its own SQL: generated columns, checks, an enum, a view
/// and triggers. The share of an order divides two numbers, which each engine computes in its own way. The kind of an
/// audit row is given before it is written in MySQL and PostgreSQL, and updated after it in SQLite, which can't give
/// it before.
fn ledger_statements(driver: Driver) -> Vec<String> {
    let mut statements: Vec<String> = match driver {
        Driver::Mysql | Driver::Mariadb => vec![
            "create table customers (id int auto_increment primary key, first_name varchar(50) not null, \
             last_name varchar(50) not null, status enum('active','closed') not null default 'active', \
             full_name varchar(101) generated always as (concat(first_name, ' ', last_name)) stored, \
             constraint customers_name_check check (first_name <> ''))"
                .into(),
            "create table orders (id int auto_increment primary key, customer_id int not null, quantity int not null, \
             price decimal(8,2) not null, total decimal(10,2) generated always as (price * quantity) virtual, \
             share decimal(10,4) generated always as (price / quantity) virtual, \
             constraint orders_quantity_check check (quantity > 0), \
             constraint orders_customer_id_foreign foreign key (customer_id) references customers (id))"
                .into(),
            "create table audit (id int auto_increment primary key, order_id int not null, kind varchar(10) null)"
                .into(),
            "create trigger orders_audit after insert on orders for each row \
             insert into audit (order_id) values (new.id)"
                .into(),
            "create trigger audit_kind before insert on audit for each row set new.kind = 'order'".into(),
            "create trigger orders_price before insert on orders for each row \
             if new.price > 1000 then signal sqlstate '45000' set message_text = 'price too high'; end if"
                .into(),
        ],
        Driver::Pgsql => vec![
            "create type customer_status as enum ('active', 'closed')".into(),
            "create table customers (id serial primary key, first_name varchar(50) not null, \
             last_name varchar(50) not null, status customer_status not null default 'active', \
             full_name varchar(101) generated always as (first_name || ' ' || last_name) stored, \
             constraint customers_name_check check (first_name <> ''))"
                .into(),
            "create table orders (id serial primary key, customer_id int not null references customers (id), \
             quantity int not null, price numeric(8,2) not null, \
             total numeric(10,2) generated always as (price * quantity) stored, \
             share numeric(10,4) generated always as (price / quantity) stored, \
             constraint orders_quantity_check check (quantity > 0))"
                .into(),
            "create table audit (id serial primary key, order_id int not null, kind varchar(10) null)".into(),
            "create function orders_audit() returns trigger language plpgsql as $$ \
             begin insert into audit (order_id) values (new.id); return new; end $$"
                .into(),
            "create trigger orders_audit after insert on orders for each row execute function orders_audit()".into(),
            "create function audit_kind() returns trigger language plpgsql as $$ \
             begin new.kind := 'order'; return new; end $$"
                .into(),
            "create trigger audit_kind before insert on audit for each row execute function audit_kind()".into(),
            "create function orders_price() returns trigger language plpgsql as $$ \
             begin raise exception 'price too high'; end $$"
                .into(),
            "create trigger orders_price before insert on orders for each row when (new.price > 1000) \
             execute function orders_price()"
                .into(),
        ],
        Driver::Sqlite => vec![
            "create table customers (id integer primary key autoincrement, first_name varchar(50) not null, \
             last_name varchar(50) not null, \
             status varchar(10) not null default 'active' check (status in ('active', 'closed')), \
             full_name varchar(101) generated always as (first_name || ' ' || last_name) stored, \
             constraint customers_name_check check (first_name <> ''))"
                .into(),
            "create table orders (id integer primary key autoincrement, customer_id integer not null, \
             quantity integer not null, price numeric(8,2) not null, \
             total numeric(10,2) generated always as (price * quantity) virtual, \
             share numeric(10,4) generated always as (price / quantity) virtual, \
             constraint orders_quantity_check check (quantity > 0), \
             foreign key (customer_id) references customers (id))"
                .into(),
            "create table audit (id integer primary key autoincrement, order_id integer not null, \
             kind varchar(10) null)"
                .into(),
            "create trigger orders_audit after insert on orders begin \
             insert into audit (order_id) values (new.id); end"
                .into(),
            "create trigger audit_kind after insert on audit begin \
             update audit set kind = 'order' where id = new.id; end"
                .into(),
            "create trigger orders_price before insert on orders begin \
             select raise(abort, 'price too high') where new.price > 1000; end"
                .into(),
        ],
    };

    statements.extend([
        "insert into customers (first_name, last_name, status) values ('Ada', 'Lovelace', 'active'), \
         ('Alan', 'Turing', 'closed')"
            .into(),
        "insert into orders (customer_id, quantity, price) values (1, 2, 12.50), (1, 4, 3.00), (2, 3, 10.00)".into(),
        "create view big_orders as select o.id, c.full_name, o.total from orders o \
         join customers c on c.id = o.customer_id where o.quantity > 2"
            .into(),
    ]);

    statements
}

async fn ledger(driver: Driver) -> laravel::Result<ConnectionSettings> {
    let settings = server(driver, &unique_name("ledger"));
    let mut database = open(&settings, true).await?;

    for statement in ledger_statements(driver) {
        database.execute(&statement).await?;
    }

    // An index on an expression, partial in PostgreSQL. MariaDB and MySQL before 8.0.13 have none.
    let index = match driver {
        Driver::Mysql if !older_mysql().await? => {
            Some("create index customers_last_lower on customers ((lower(last_name)))")
        }
        Driver::Pgsql => {
            Some("create index customers_last_lower on customers (lower(last_name)) where first_name <> ''")
        }
        Driver::Sqlite => Some("create index customers_last_lower on customers (lower(last_name))"),
        _ => None,
    };

    if let Some(index) = index {
        database.execute(index).await?;
    }

    database.close().await;

    Ok(settings)
}

/// The numbers of a query, whatever the engine writes them as.
async fn numbers(database: &mut Database, sql: &str) -> laravel::Result<Vec<Option<f64>>> {
    Ok(texts(database, sql)
        .await?
        .into_iter()
        .map(|row| row[0].as_deref().and_then(|value| value.parse().ok()))
        .collect())
}

/// Clone the ledger of `source` into a new database of `target`, then check what the target makes of its
/// expressions. With an anonymisation of the orders, a share the target can't compute is left empty.
async fn clone_ledger_and_check(source: Driver, target: Driver, anonymised: bool) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let source_settings = ledger(source).await?;
    let target_settings = server(target, &unique_name("ledger_clone"));
    let request = CloningRequest {
        source: source_settings.clone(),
        target: target_settings.clone(),
        create_database: true,
        options: CloningOptions::default(),
        excluded: Vec::new(),
        anonymisation: anonymised.then(|| AnonymisationRequest {
            tables: [(
                "orders".to_owned(),
                [(
                    "price".to_owned(),
                    serde_json::json!({ "strategy": "static", "value": "1.00" }),
                )]
                .into(),
            )]
            .into(),
            ..AnonymisationRequest::default()
        }),
    };

    let report = clone_database(&request, &tunnels, &CloningProgress::detached()).await;
    let checked = async {
        let report = report.map_err(|error| laravel::Error::msg(error.to_string()))?;
        let pair = format!("{source:?} → {target:?}");
        let family = Family::of(target);
        let same_family = Family::of(source) == family;
        let has_warning = |key: &str| report.warnings.iter().any(|warning| warning.contains(key));

        assert!(
            report
                .tables
                .iter()
                .all(|table| table.status == TableStatus::Transferred),
            "{pair}: {report:#?}"
        );

        let mut clone = open(&target_settings, false).await?;

        // The index on an expression is translated, unless the target indexes no expression or, for MySQL, has no
        // partial index.
        let older = (source == Driver::Mysql || target == Driver::Mysql) && older_mysql().await?;
        let indexed = match source {
            Driver::Mysql => !older,
            Driver::Mariadb => false,
            Driver::Pgsql | Driver::Sqlite => true,
        };
        let takes_it = match target {
            Driver::Mysql => !older && source != Driver::Pgsql,
            Driver::Mariadb => false,
            Driver::Pgsql | Driver::Sqlite => true,
        };
        let schema = DatabaseSchema::read(&mut clone).await?;
        let recreated = schema.table("customers").is_some_and(|table| {
            table
                .indexes
                .iter()
                .any(|index| index.name.ends_with("customers_last_lower") && !index.expressions.is_empty())
        });

        assert_eq!(
            recreated,
            indexed && takes_it,
            "{pair}: {:?}",
            schema.table("customers")
        );
        assert_eq!(
            has_warning("index_skipped"),
            indexed && !takes_it,
            "{pair}: {:?}",
            report.warnings
        );

        // The trigger ran in the source only: the cloning doesn't run it on the copied rows.
        assert_eq!(count(&mut clone, "audit").await?, 3, "{pair}");

        let full_names = format!("select {} from customers order by id", as_text(family, "full_name"));
        let totals = format!("select {} from orders order by id", as_text(family, "total"));
        let shares = format!("select {} from orders order by id", as_text(family, "share"));

        assert_eq!(
            texts(&mut clone, &full_names).await?,
            [[Some("Ada Lovelace".to_owned())], [Some("Alan Turing".to_owned())]],
            "{pair}"
        );

        let price = if anonymised { [1.0, 1.0, 1.0] } else { [12.5, 3.0, 10.0] };

        assert_eq!(
            numbers(&mut clone, &totals).await?,
            [Some(price[0] * 2.0), Some(price[1] * 4.0), Some(price[2] * 3.0)],
            "{pair}"
        );

        // Each engine divides in its own way: another one gets the source's shares, or none when the prices are
        // hidden.
        let shares = numbers(&mut clone, &shares).await?;
        let mut original = open(&source_settings, false).await?;
        let source_shares = format!(
            "select {} from orders order by id",
            as_text(Family::of(source), "share")
        );
        let source_shares = numbers(&mut original, &source_shares).await?;
        let hundredths = |values: &[Option<f64>]| -> Vec<Option<i64>> {
            values
                .iter()
                .map(|value| value.map(|value| (value * 100.0).round() as i64))
                .collect()
        };

        original.close().await;

        match anonymised {
            false => assert_eq!(hundredths(&shares), hundredths(&source_shares), "{pair}"),
            true => {
                assert_eq!(shares, [None, None, None], "{pair}");
                assert!(has_warning("generated_emptied"), "{pair}: {:?}", report.warnings);
            }
        }

        assert_eq!(
            same_family,
            !has_warning("generated_copied") && !has_warning("generated_emptied"),
            "{pair}: {:?}",
            report.warnings
        );
        assert_eq!(
            texts(
                &mut clone,
                &format!("select {} from big_orders", as_text(family, "count(*)"))
            )
            .await?,
            [[Some("2".to_owned())]],
            "{pair}"
        );

        // The target computes the generated columns of a new row, and refuses what the checks and the enum refuse.
        clone
            .execute("insert into customers (first_name, last_name) values ('Grace', 'Hopper')")
            .await?;
        assert_eq!(
            texts(
                &mut clone,
                &format!(
                    "select {} from customers where first_name = 'Grace'",
                    as_text(family, "full_name")
                )
            )
            .await?,
            [[Some("Grace Hopper".to_owned())]],
            "{pair}"
        );

        // MySQL 5.7 reads checks without enforcing them: its own tables have none, and a copy into it loses them. Its
        // enum is a type of its own, which the copy of its family keeps.
        let source_database = open(&source_settings, false).await?;
        let source_checks = source_database.enforces_checks();

        source_database.close().await;

        let checks_kept = source_checks && clone.enforces_checks();
        let enum_kept = clone.enforces_checks() || Family::of(source) == Family::Mysql;

        for (refused, kept) in [
            (
                "insert into customers (first_name, last_name) values ('', 'Nobody')",
                checks_kept,
            ),
            (
                "insert into customers (first_name, last_name, status) values ('Bob', 'Smith', 'lost')",
                enum_kept,
            ),
            (
                "insert into orders (customer_id, quantity, price) values (1, -1, 1.00)",
                checks_kept,
            ),
        ] {
            assert_eq!(clone.execute(refused).await.is_err(), kept, "{pair}: {refused}");
        }

        assert_eq!(
            has_warning("checks_ignored"),
            source_checks && !clone.enforces_checks(),
            "{pair}: {:?}",
            report.warnings
        );

        // An order MySQL 5.7 took above is audited as well.
        let audited = count(&mut clone, "audit").await?;

        clone
            .execute("insert into orders (customer_id, quantity, price) values (2, 1, 5.00)")
            .await?;

        // The triggers run in the target, translated when it is of another family. SQLite can't give a value to the
        // new row, and MySQL can't update the table of its trigger.
        let kind_given = match (Family::of(source), family) {
            (Family::Sqlite, Family::Mysql) => false,
            (source, Family::Sqlite) => source == Family::Sqlite,
            _ => true,
        };

        assert_eq!(count(&mut clone, "audit").await?, audited + 1, "{pair}");
        assert_eq!(
            texts(&mut clone, "select kind from audit order by id desc").await?[0],
            [kind_given.then(|| "order".to_owned())],
            "{pair}"
        );
        assert_eq!(
            has_warning("trigger_skipped"),
            !kind_given,
            "{pair}: {:?}",
            report.warnings
        );
        assert!(
            clone
                .execute("insert into orders (customer_id, quantity, price) values (1, 1, 5000.00)")
                .await
                .is_err(),
            "{pair}"
        );

        clone.close().await;

        Ok::<_, laravel::Error>(())
    }
    .await;

    drop_database(&source_settings).await;
    drop_database(&target_settings).await;

    checked
}

#[laravel::test]
async fn a_sqlite_database_keeps_its_expressions_views_and_triggers(_app: Application) -> laravel::Result<()> {
    clone_ledger_and_check(Driver::Sqlite, Driver::Sqlite, false).await
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers described above `server`"]
async fn each_engine_writes_the_expressions_of_each_engine(_app: Application) -> laravel::Result<()> {
    let drivers = [Driver::Mysql, Driver::Mariadb, Driver::Pgsql, Driver::Sqlite];

    for source in drivers {
        for target in drivers {
            println!("{source:?} → {target:?}");
            clone_ledger_and_check(source, target, false).await?;
        }
    }

    clone_ledger_and_check(Driver::Pgsql, Driver::Mysql, true).await?;
    clone_ledger_and_check(Driver::Mysql, Driver::Sqlite, true).await
}

/// Make a database of `driver` from the given statements.
async fn database_of(driver: Driver, prefix: &str, statements: &[&str]) -> laravel::Result<ConnectionSettings> {
    let settings = server(driver, &unique_name(prefix));
    let mut database = open(&settings, true).await?;

    for statement in statements {
        database.execute(statement).await?;
    }

    database.close().await;

    Ok(settings)
}

/// Clone `source` into a new database of `target`, every table transferred.
async fn clone_into(source: &ConnectionSettings, target: Driver) -> laravel::Result<ConnectionSettings> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let target_settings = server(target, &unique_name("clone"));
    let request = CloningRequest {
        source: source.clone(),
        target: target_settings.clone(),
        create_database: true,
        options: CloningOptions::default(),
        excluded: Vec::new(),
        anonymisation: None,
    };
    let report = clone_database(&request, &tunnels, &CloningProgress::detached())
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    assert_eq!(
        report.status,
        CloningStatus::Success,
        "{:?} → {target:?}: {report:#?}",
        source.driver
    );

    Ok(target_settings)
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers described above `server`"]
async fn a_unique_index_on_an_expression_compares_the_columns_it_reads(_app: Application) -> laravel::Result<()> {
    // MariaDB and MySQL before 8.0.13 index an expression through a generated column.
    let through_a_column: &[&str] = &[
        "create table members (id int primary key, tenant int, email varchar(255), \
         email_key varchar(255) as (lower(email)) virtual, unique key members_email_unique (tenant, email_key))",
    ];
    let cases: [(Driver, &[&str]); 4] = [
        (
            Driver::Mysql,
            match older_mysql().await? {
                true => through_a_column,
                false => &[
                    "create table members (id int primary key, tenant int, email varchar(255))",
                    "create unique index members_email_unique on members (tenant, (lower(email)))",
                ],
            },
        ),
        (Driver::Mariadb, through_a_column),
        (
            Driver::Pgsql,
            &[
                "create table members (id int primary key, tenant int, email varchar(255))",
                "create unique index members_email_unique on members (tenant, lower((email)::text)) \
                 where tenant is not null",
            ],
        ),
        (
            Driver::Sqlite,
            &[
                "create table members (id integer primary key, tenant int, email varchar(255))",
                "create unique index members_email_unique on members (tenant, lower(email) collate nocase desc)",
            ],
        ),
    ];

    for (driver, statements) in cases {
        let settings = database_of(driver, "members", statements).await?;
        let read = async {
            let mut database = open(&settings, false).await?;
            let schema = DatabaseSchema::read(&mut database).await?;

            database.close().await;

            let index = schema
                .table("members")
                .and_then(|table| table.indexes.iter().find(|index| index.name == "members_email_unique"))
                .cloned()
                .ok_or_else(|| laravel::Error::msg("no index"))?;

            assert!(index.unique, "{driver:?}");
            assert_eq!(
                index.compared_columns,
                Some(vec!["tenant".to_owned(), "email".to_owned()]),
                "{driver:?}: {index:?}"
            );

            Ok::<_, laravel::Error>(())
        }
        .await;

        drop_database(&settings).await;
        read?;
    }

    Ok(())
}

#[laravel::test]
async fn a_sqlite_clone_keeps_the_type_of_each_value_whatever_its_column_declares(
    _app: Application,
) -> laravel::Result<()> {
    let source = database_of(
        Driver::Sqlite,
        "loose",
        &[
            "create table loose (id integer primary key, untyped, blobby blob, flag boolean, amount numeric)",
            "insert into loose values (1, 3.25, 'not a blob', 'yes', '12abc'), (2, x'89504e47', x'00ff', 1, 1.5), \
             (3, 'text', null, null, 7)",
        ],
    )
    .await?;
    let checked = async {
        let target = clone_into(&source, Driver::Sqlite).await?;
        let sql = "select typeof(untyped) || ' ' || quote(untyped), typeof(blobby) || ' ' || quote(blobby), \
                   typeof(flag) || ' ' || quote(flag), typeof(amount) || ' ' || quote(amount) from loose order by id";
        let mut original = open(&source, false).await?;
        let mut clone = open(&target, false).await?;
        let expected = texts(&mut original, sql).await?;

        assert_eq!(texts(&mut clone, sql).await?, expected);
        assert_eq!(expected[1][0].as_deref(), Some("blob X'89504E47'"));

        original.close().await;
        clone.close().await;
        drop_database(&target).await;

        Ok::<_, laravel::Error>(())
    }
    .await;

    drop_database(&source).await;

    checked
}

/// Clone the spatial and bit values of MySQL or MariaDB into `target`: their own bytes into the same family, their
/// text elsewhere.
async fn clone_shapes_and_check(source: Driver, target: Driver) -> laravel::Result<()> {
    let (spot, srid) = match source {
        Driver::Mysql if !older_mysql().await? => ("point srid 4326", 4326),
        _ => ("point", 0),
    };
    let wide = "1".repeat(64);
    let source_settings = database_of(
        source,
        "shapes",
        &[
            &format!("create table shapes (id int primary key, spot {spot} null, area geometry null, flags bit(4) null, wide bit(64) null)"),
            &format!(
                "insert into shapes values (1, st_geomfromtext('POINT(1.5 2)', {srid}), \
                 st_geomfromtext('POLYGON((0 0,1 0,1 1,0 0))'), b'1010', b'{wide}'), (2, null, null, null, null)"
            ),
        ],
    )
    .await?;
    let checked = async {
        let target_settings = clone_into(&source_settings, target).await?;
        let mut clone = open(&target_settings, false).await?;
        let pair = format!("{source:?} → {target:?}");

        if clone.family() == Family::Mysql {
            let sql = "select hex(spot), hex(area), hex(flags), hex(wide) from shapes order by id";
            let mut original = open(&source_settings, false).await?;

            assert_eq!(
                texts(&mut clone, sql).await?,
                texts(&mut original, sql).await?,
                "{pair}"
            );

            original.close().await;
        } else {
            let family = clone.family();
            let sql = format!(
                "select {}, {}, {}, {} from shapes order by id",
                as_text(family, "spot"),
                as_text(family, "area"),
                as_text(family, "flags"),
                as_text(family, "wide")
            );
            let text = |value: &str| Some(value.to_owned());

            assert_eq!(
                texts(&mut clone, &sql).await?,
                [
                    vec![
                        text("POINT(1.5 2)"),
                        text("POLYGON((0 0,1 0,1 1,0 0))"),
                        text("1010"),
                        text(&wide)
                    ],
                    vec![None, None, None, None],
                ],
                "{pair}"
            );
        }

        clone.close().await;
        drop_database(&target_settings).await;

        Ok::<_, laravel::Error>(())
    }
    .await;

    drop_database(&source_settings).await;

    checked
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers described above `server`"]
async fn the_spatial_and_bit_values_of_mysql_are_cloned_into_each_engine(_app: Application) -> laravel::Result<()> {
    for source in [Driver::Mysql, Driver::Mariadb] {
        for target in [source, Driver::Pgsql, Driver::Sqlite] {
            println!("{source:?} → {target:?}");
            clone_shapes_and_check(source, target).await?;
        }
    }

    clone_shapes_and_check(Driver::Mariadb, Driver::Mysql).await?;
    clone_shapes_and_check(Driver::Mysql, Driver::Mariadb).await
}

/// Make a database of `source` from the statements, clone it into `target`, and read the clone with `sql`, each value
/// as text.
async fn clone_and_read(
    source: Driver,
    statements: &[&str],
    target: Driver,
    sql: &str,
) -> laravel::Result<Vec<Vec<Option<String>>>> {
    let source_settings = database_of(source, "uncommon", statements).await?;
    let read = async {
        let target_settings = clone_into(&source_settings, target).await?;
        let mut clone = open(&target_settings, false).await?;
        let rows = texts(&mut clone, sql).await;

        clone.close().await;
        drop_database(&target_settings).await;

        rows
    }
    .await;

    drop_database(&source_settings).await;

    read
}

fn rows(rows: &[&[Option<&str>]]) -> Vec<Vec<Option<String>>> {
    rows.iter()
        .map(|row| row.iter().map(|value| value.map(str::to_owned)).collect())
        .collect()
}

#[laravel::test]
#[ignore = "needs the MySQL, MariaDB and PostgreSQL servers described above `server`"]
async fn the_types_of_one_engine_reach_another_without_losing_a_value(_app: Application) -> laravel::Result<()> {
    // The composite types, domains and enums of PostgreSQL are made again before the tables that use them.
    let postgres_types = [
        "create type mood as enum ('happy', 'sad')",
        "create domain positive as int not null check (value > 0)",
        "create type pair as (a positive, b text, feeling mood)",
        "create table things (id int primary key, couple pair, amount positive, feeling mood, ip inet)",
        "insert into things values (1, row(1, 'x', 'sad'), 5, 'happy', '192.168.1.1')",
    ];

    assert_eq!(
        clone_and_read(
            Driver::Pgsql,
            &postgres_types,
            Driver::Pgsql,
            "select couple::text, amount::text, feeling::text, ip::text from things"
        )
        .await?,
        rows(&[&[Some("(1,x,sad)"), Some("5"), Some("happy"), Some("192.168.1.1/32")]])
    );
    // A domain is its base type elsewhere, and an address is written as PostgreSQL shows it.
    assert_eq!(
        clone_and_read(
            Driver::Pgsql,
            &postgres_types,
            Driver::Sqlite,
            "select typeof(amount), ip from things"
        )
        .await?,
        rows(&[&[Some("integer"), Some("192.168.1.1")]])
    );

    // The uuid and inet6 of MariaDB become types MySQL has.
    assert_eq!(
        clone_and_read(
            Driver::Mariadb,
            &[
                "create table hosts (id uuid primary key, ip inet6 not null)",
                "insert into hosts values ('a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', '2001:db8::1')",
            ],
            Driver::Mysql,
            "select id, ip from hosts"
        )
        .await?,
        rows(&[&[Some("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"), Some("2001:db8::1")]])
    );

    // A MySQL time holding durations is an interval in PostgreSQL; one holding times of day stays a time.
    assert_eq!(
        clone_and_read(
            Driver::Mysql,
            &[
                "create table shifts (id int primary key, length time, starts time)",
                "insert into shifts values (1, '-838:59:59', '08:30:00'), (2, '30:00:00', '23:59:59')",
            ],
            Driver::Pgsql,
            "select length::text, pg_typeof(length)::text, starts::text, pg_typeof(starts)::text from shifts order by id"
        )
        .await?,
        rows(&[
            &[Some("-838:59:59"), Some("interval"), Some("08:30:00"), Some("time without time zone")],
            &[Some("30:00:00"), Some("interval"), Some("23:59:59"), Some("time without time zone")],
        ])
    );
    // A PostgreSQL time with its time zone is in UTC elsewhere.
    assert_eq!(
        clone_and_read(
            Driver::Pgsql,
            &[
                "create table meetings (id int primary key, at_time timetz)",
                "insert into meetings values (1, '10:20:30+02')",
            ],
            Driver::Mysql,
            "select cast(at_time as char) from meetings"
        )
        .await?,
        rows(&[&[Some("08:20:30")]])
    );

    // SQLite keeps 15 digits of a number: a longer one stays a text.
    assert_eq!(
        clone_and_read(
            Driver::Mysql,
            &[
                "create table amounts (id int primary key, huge decimal(65,30), small decimal(10,2))",
                "insert into amounts values (1, 12345678901234567890123456789012345.123456789012345678901234567890, 12.50)",
            ],
            Driver::Sqlite,
            "select huge, typeof(small) from amounts"
        )
        .await?,
        rows(&[&[
            Some("12345678901234567890123456789012345.123456789012345678901234567890"),
            Some("real")
        ]])
    );
    assert_eq!(
        clone_and_read(
            Driver::Pgsql,
            &[
                "create table amounts (id int primary key, big numeric, plain numeric)",
                "insert into amounts values (1, 123456789012345678901234567890.123456789, 1.5)",
            ],
            Driver::Sqlite,
            "select big, typeof(plain) from amounts"
        )
        .await?,
        rows(&[&[Some("123456789012345678901234567890.123456789"), Some("real")]])
    );

    // A SQLite column that holds blobs keeps their bytes in a binary column.
    let loose = [
        "create table loose (id integer primary key, anything)",
        "insert into loose values (1, x'89504e47'), (2, 'text'), (3, 3.25)",
    ];

    assert_eq!(
        clone_and_read(
            Driver::Sqlite,
            &loose,
            Driver::Pgsql,
            "select encode(anything, 'hex') from loose order by id"
        )
        .await?,
        rows(&[&[Some("89504e47")], &[Some("74657874")], &[Some("332e3235")]])
    );
    assert_eq!(
        clone_and_read(
            Driver::Sqlite,
            &loose,
            Driver::Mysql,
            "select lower(hex(anything)) from loose order by id"
        )
        .await?,
        rows(&[&[Some("89504e47")], &[Some("74657874")], &[Some("332e3235")]])
    );

    Ok(())
}

#[laravel::test]
async fn the_options_decide_what_happens_to_the_target_and_to_the_tables_left_out(
    _app: Application,
) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let source_settings = shop(Driver::Sqlite).await?;
    let target_settings = server(Driver::Sqlite, &unique_name("clone"));
    let mut target = open(&target_settings, true).await?;

    // An earlier copy: its posts lack a column and have one of their own, and a table the source doesn't have.
    for statement in [
        "create table posts (id integer primary key, user_id integer not null, title varchar not null, legacy text)",
        "insert into posts (user_id, title, legacy) values (1, 'Old post', 'old')",
        "create table old_stuff (id integer primary key)",
    ] {
        target.execute(statement).await?;
    }

    target.close().await;

    let request = CloningRequest {
        source: source_settings.clone(),
        target: target_settings.clone(),
        create_database: false,
        options: CloningOptions {
            drop_unknown_tables: true,
            drop_extra_columns: true,
            ..CloningOptions::default()
        },
        excluded: vec!["tags".to_owned()],
        anonymisation: None,
    };

    let report = clone_database(&request, &tunnels, &CloningProgress::detached())
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let status = |name: &str| {
        report
            .tables
            .iter()
            .find(|table| table.name == name)
            .map(|table| table.status)
    };

    assert_eq!(status("tags"), Some(TableStatus::SkippedByFlag));
    assert_eq!(status("post_tag"), Some(TableStatus::SkippedByCascade));
    assert_eq!(status("posts"), Some(TableStatus::Transferred));
    assert_eq!(status("users"), Some(TableStatus::Transferred));

    let mut clone = open(&target_settings, false).await?;
    let schema = DatabaseSchema::read(&mut clone).await?;
    let posts = schema.table("posts").expect("the posts are kept");

    assert!(schema.table("old_stuff").is_none());
    assert!(schema.table("tags").is_none());
    assert!(posts.column("published_at").is_some());
    assert!(posts.column("legacy").is_none());
    assert_eq!(count(&mut clone, "posts").await?, 2500);

    clone.close().await;
    drop_database(&source_settings).await;
    drop_database(&target_settings).await;

    Ok(())
}

#[laravel::test]
async fn a_cancelled_cloning_stops_before_its_next_table(_app: Application) -> laravel::Result<()> {
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let source_settings = shop(Driver::Sqlite).await?;
    let target_settings = server(Driver::Sqlite, &unique_name("clone"));
    let request = CloningRequest {
        source: source_settings.clone(),
        target: target_settings.clone(),
        create_database: true,
        options: CloningOptions::default(),
        excluded: Vec::new(),
        anonymisation: None,
    };
    let progress = CloningProgress::detached();

    progress.cancel();

    let cloned = clone_database(&request, &tunnels, &progress).await;

    assert!(
        matches!(cloned, Err(app::cloning::CloningError::Cancelled)),
        "{cloned:?}"
    );

    drop_database(&source_settings).await;
    drop_database(&target_settings).await;

    Ok(())
}

#[laravel::test]
async fn the_draft_works_on_its_clone_once_cloned(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let source = shop(Driver::Sqlite).await?;
    let target = server(Driver::Sqlite, &unique_name("clone"));
    let config = create!(DriverConfig::factory() {
        project: Project::factory().draft(),
        driver_id: Driver::Sqlite,
        host: None::<String>,
        port: None::<String>,
        username: None::<String>,
        password: None::<String>,
        database: source.database.clone(),
    })
    .await?;
    let url = format!("/projects/{}/save-with-cloning", config.project_id);
    let payload = |database: &str| {
        json!({
            "cloningId": "first",
            "cloningDriverConfig": { "driver_id": "sqlite", "database": database, "create_database_if_not_exists": true },
            "options": { "drop_unknown_tables": false },
            "agentDisabled": ["users"],
            "cloningDisabled": ["post_tag"],
        })
    };

    app.post(&url)
        .acting_as(&user)
        .header("accept", "application/json")
        .json(payload(&source.database))
        .await
        .assert_unprocessable()
        .assert_invalid(&["cloningFailed"]);

    app.post(&url)
        .acting_as(&user)
        .json(payload(&target.database))
        .await
        .assert_ok()
        .assert_json_path("status", "success")
        .assert_json_path("projectId", config.project_id.to_string())
        .assert_json_path("report.totalRows", 3 + 2500 + 2);

    let config = DriverConfig::query().find_or_fail(config.id).await?;
    let project = Project::query().find_or_fail(config.project_id).await?;

    assert_eq!(config.settings().database, target.database);
    assert_eq!(
        config.disabled_tables.as_deref().cloned(),
        Some(vec!["users".to_owned()])
    );
    assert_eq!(project.status, ProjectStatus::Active);

    app.get(format!("/projects/{}/cloning/first/progress", config.project_id))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json(json!({}));

    drop_database(&source).await;
    drop_database(&target).await;

    Ok(())
}

#[laravel::test]
async fn an_open_project_keeps_its_database_and_its_clone_becomes_a_new_project(
    app: Application,
) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let source = shop(Driver::Sqlite).await?;
    let config = create!(DriverConfig::factory() {
        driver_id: Driver::Sqlite,
        host: None::<String>,
        port: None::<String>,
        username: None::<String>,
        password: None::<String>,
        database: source.database.clone(),
    })
    .await?;
    let project = Project::query().find_or_fail(config.project_id).await?;
    let mut targets = Vec::new();

    for (round, expected_name) in [
        (1, format!("{} (clone)", project.name)),
        (2, format!("{} (clone 2)", project.name)),
    ] {
        let target = server(Driver::Sqlite, &unique_name("clone"));
        let response = app
            .post(format!("/projects/{}/save-with-cloning", project.id))
            .acting_as(&user)
            .json(json!({
                "cloningId": format!("open-{round}"),
                "cloningDriverConfig": {
                    "driver_id": "sqlite",
                    "database": target.database,
                    "create_database_if_not_exists": true,
                    "from_id": project.id.to_string(),
                },
                "agentDisabled": ["users"],
            }))
            .await;

        response.assert_ok().assert_json_path("status", "success");

        let clone_id = response.json()["projectId"].as_str().unwrap_or_default().to_owned();
        let clone = Project::query()
            .find_or_fail(clone_id.parse::<laravel::str::Ulid>()?)
            .await?;
        let clone_config = DriverConfig::query()
            .filter(DriverConfig::project_id.eq(clone.id))
            .first_or_fail()
            .await?;

        assert_ne!(clone.id, project.id);
        assert_eq!(clone.name, expected_name);
        assert_eq!(clone.path, project.path);
        assert_eq!(clone.status, ProjectStatus::Active);
        assert_eq!(clone_config.settings().database, target.database);
        assert_eq!(
            clone_config.disabled_tables.as_deref().cloned(),
            Some(vec!["users".to_owned()])
        );

        targets.push(target);
    }

    let config = DriverConfig::query().find_or_fail(config.id).await?;

    assert_eq!(config.settings().database, source.database);

    drop_database(&source).await;

    for target in &targets {
        drop_database(target).await;
    }

    Ok(())
}

#[laravel::test]
async fn the_rowid_of_sqlite_and_the_keys_of_a_table_without_rowid_are_never_null(
    _app: Application,
) -> laravel::Result<()> {
    let source = database_of(
        Driver::Sqlite,
        "keys",
        &[
            "create table rows_with_id (id integer primary key, label text)",
            "create table loose_key (code text primary key)",
            "create table pairs (a integer, b text, primary key (a, b)) without rowid",
        ],
    )
    .await?;
    let checked = async {
        let mut database = open(&source, false).await?;
        let schema = DatabaseSchema::read(&mut database).await?;
        let column = |table: &str, name: &str| {
            schema
                .tables
                .iter()
                .find(|schema| schema.name == table)
                .and_then(|schema| schema.columns.iter().find(|column| column.name == name))
                .map(|column| (column.nullable, column.auto_increment))
        };

        assert_eq!(column("rows_with_id", "id"), Some((false, true)));
        assert_eq!(column("rows_with_id", "label"), Some((true, false)));
        // Outside the rowid, SQLite lets NULL in a primary key.
        assert_eq!(column("loose_key", "code"), Some((true, false)));
        assert_eq!(column("pairs", "a"), Some((false, false)));
        assert_eq!(column("pairs", "b"), Some((false, false)));

        database.close().await;

        Ok::<_, laravel::Error>(())
    }
    .await;

    drop_database(&source).await;

    checked
}
