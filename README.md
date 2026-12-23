# mail-cli

Composable, scriptable Unix CLI for email over JMAP (RFC 8620 / RFC 8621).

- Works interactively in the terminal, in shell pipelines, in CI/CD, and from Neovim Lua (`vim.json.decode()`).
- JMAP only in v1 (no IMAP, no SMTP).
- Tested against Fastmail; works with any RFC 8620/8621 JMAP server.

## Install

```sh
cargo install --path .
```

## Configuration

Field-by-field precedence:
1. Environment variables: `MAIL_CLI_URL`, `MAIL_CLI_TOKEN`
2. Config file: `$XDG_CONFIG_HOME/mail-cli/config.toml` (fallback: `~/.config/mail-cli/config.toml`)

```toml
url = "https://api.fastmail.com/jmap/session"
token = "fmu1-..."
default_limit = 20
```

`apiUrl`, `accountId`, `downloadUrl`, and `maxObjectsInSet` are discovered dynamically from the JMAP session.

## Usage

### Commands
- `mail-cli mailboxes` — list mailboxes with unread/total counts
- `mail-cli list [--mailbox INBOX] [--limit <n>] [--unread]` — list recent emails
- `mail-cli read [id] [--raw | --html]` — read one email (argument or single ID on stdin)
- `mail-cli search [query] [--sender <str>] [--subject <str>] [--mailbox <name>] [--unread] [--limit <n>]` — native JMAP substring filtering (no glob rewriting)
- `mail-cli flag <flag> [ids...] [--remove]` — add or remove standard aliases (`read`, `unread`, `flagged`/`star`, `answered`, `draft`, `forwarded`) or custom JMAP keywords

### Output Formats & Piping
- Global flags: `--format <human|ids|json>` and `--json` (mutually exclusive).
- Defaults when `--format` is omitted:
  - TTY `stdout` -> `human`
  - piped `stdout` -> `ids` (one JMAP ID per line)
  - exception: `read` always emits message content when piped unless `--format json` is passed.
- Diagnostics go to `stderr`; `stdout` contains pure data only.
- `flag` exits `0` (no-op) when piped `stdin` is empty.

### Exit Codes
- `0`: success (including empty-pipe no-op)
- `1`: network, HTTP, or JMAP API error
- `2`: usage / invalid arguments
- `3`: configuration or authentication error
- `4`: resource not found

## Examples

```sh
mail-cli search --sender x@example.com --subject "bill" | mail-cli flag bills
mail-cli list --unread --limit 1 | mail-cli read
mail-cli list --mailbox INBOX --json
```

## Development

```sh
cargo test
```

All tests run offline against a local mock HTTP server using synthetic fixtures. See `SPEC.md` and `AGENTS.md` for architecture and repository rules.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT License](LICENSE-MIT) at your option.
