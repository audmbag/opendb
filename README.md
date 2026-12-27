# OpenDB

**Talk to your database. It stays with you.**

OpenDB is an AI agent for MySQL, MariaDB, PostgreSQL and SQLite. Ask in plain language: it writes the SQL, answers
with a table or a chart, and waits for your approval before any write. It runs on your machine, with a local model
or your own API key.

**Website and documentation: [opendb.tools](https://opendb.tools)**

> [!WARNING]
> **OpenDB is in beta.** Expect bugs, and changes from one version to the next. Do not give it write access to a
> production database: start in **Read-only** mode, on a copy, or on a clone of your database (anonymized if you use a
> cloud provider). The agent waits for your approval before any write, but what you approve runs for real.
>
> Please report what goes wrong in the [issues](https://github.com/audmbag/opendb/issues), and security issues
> privately, as [SECURITY.md](SECURITY.md) explains.

## Install

**Linux and macOS**

```sh
curl -fsSL https://github.com/audmbag/opendb/releases/latest/download/install.sh | sh
```

**Windows** (PowerShell)

```powershell
irm https://github.com/audmbag/opendb/releases/latest/download/install.ps1 | iex
```

Then run `opendb serve`, open <http://127.0.0.1:8000> and log in with `opendb` / `opendb` (change the password when
asked). Add an AI provider in **Settings → AI agent**, create a project and ask your first question.

## Development

You need [Rust](https://rustup.rs), [Bun](https://bun.com) and [Node.js](https://nodejs.org) (22.18+, 24.11+ or 26+): Bun
installs the packages and starts the scripts, whose tools run on Node.js. OpenDB is built with
[Laravel for Rust](https://laravel.com/rust/docs), Inertia and React.

```sh
git clone https://github.com/audmbag/opendb.git && cd opendb
bun install
cp .env.example .env && cargo run -- key:generate && cargo run -- migrate
bun run dev
```

Tests: `cargo test`. The tests of MySQL, MariaDB and PostgreSQL are ignored unless you run them with
`cargo test -- --include-ignored`, with the database servers that [the CI](.github/workflows/ci.yml) starts.

## License

[MIT](LICENSE)
