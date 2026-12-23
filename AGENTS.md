# AGENTS.md

- **Repository language**: write everything in the repository (code, comments, docs, specs, errors, commit messages) in English.
- **Commit convention**: use Conventional Commits (`feat:`, `fix:`, `docs:`, `chore:`, `refactor:`, `test:`) with concise imperative English subjects and no trailing period.
- **v1 protocol only**: implement JMAP (RFC 8620 / RFC 8621) exclusively. Do not add IMAP, SMTP, or related dependencies.
- **No speculative v2 code**: do not create stubs, empty modules, enum variants, or dead code for Gmail API or `send`.
- **Domain / protocol boundary**: never leak JMAP wire types (RFC-specific `serde` structs, `Email/*` method names, `accountId`, session URLs) into `src/lib.rs` or `src/main.rs`. Keep them strictly inside `src/backends/jmap.rs`.
- **Dynamic JMAP session**: never hardcode `apiUrl`, `accountId`, `downloadUrl`, or `maxObjectsInSet`; always read them from the session response.
- **Standard RFC search semantics**: pass filter strings to JMAP verbatim; do not add glob parsing or strip `*` characters.
- **stdout / stderr contract**: never write logs, warnings, or decorations to `stdout`. When `stdout` is not a TTY and `--format` is omitted, `mailboxes`, `list`, `search`, and `flag` emit one ID per line; only `read` emits message content.
- **Empty pipes succeed**: when `flag` receives an empty piped `stdin`, exit `0` with no API request.
- **Secrets & tests**: never print, log, or include in errors `MAIL_CLI_TOKEN` or `config.toml` contents. Tests must run offline with synthetic fixtures / mocked servers.
- **Config precedence**: `MAIL_CLI_URL` and `MAIL_CLI_TOKEN` override `$XDG_CONFIG_HOME/mail-cli/config.toml` (fallback `~/.config/mail-cli/config.toml`) field-by-field.
