# Security policy

OpenDB holds the credentials of your databases and the keys of your AI providers, and its agent runs SQL on your
data. A flaw in it can hurt its users: thanks for reporting one privately, so that it is fixed before it is known.

## Report a vulnerability

Use [**Report a vulnerability**](https://github.com/audmbag/opendb/security/advisories/new), in the Security tab of
the repository. Only the maintainers can read it. Please do not open a public issue.

Tell us, as far as you know:

- what an attacker can do, and what they need first (access to the machine, to the network, a crafted database…);
- how to reproduce it, with the version (`opendb --version`) and the system;
- what you suggest, if anything.

OpenDB is maintained by a small team: you will get an answer as soon as possible, and we will agree with you on when
the flaw is made public, once a fixed version is out. Your name is credited in the advisory if you wish.

## Supported versions

OpenDB is in beta: only the latest published version receives fixes. Update with `opendb self-update`.

## In scope

For example:

- a write, a DDL statement or a tool call run by the agent without the approval of the user, or in read-only mode;
- a way around the tables hidden from the agent, or the anonymization of a clone;
- reading the stored database credentials or API keys, or the data of another user of the same installation;
- the web interface reached from another machine, or from a page of another site (CSRF, missing authentication);
- the MCP server answering without a valid token;
- the installers (`install.sh`, `install.ps1`) or `opendb self-update` running something else than a published release.

Out of scope: an attacker who already controls the account of the user on the machine, the default password of a
fresh installation as long as it is not changed (OpenDB asks to change it), and flaws of the AI providers themselves.
