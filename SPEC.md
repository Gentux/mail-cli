# mail-cli — MVP Specification (v1)

## 1. Purpose & Use Cases
- Composable, scriptable Unix CLI for email: interactive terminal usage, Neovim Lua plugins (`vim.json.decode()`), and CI/CD automation.
- Principles: no hidden local state, pure data on `stdout`, diagnostics on `stderr`, pipe-friendly defaults.

## 2. Scope & Non-Goals
- **v1 (MVP)**: JMAP only (RFC 8620 / RFC 8621), tested against Fastmail.
- **Out of scope**: no IMAP, no SMTP.
- **v2 readiness (design only, no code)**: architecture keeps protocol details isolated so a future Gmail API (REST) backend can be added cleanly. No Gmail stubs, empty modules, or dead code in v1.
- **v2 roadmap**: `send` via `EmailSubmission/set` (no SMTP), Gmail API backend, mailbox actions (`move`, `archive`, `delete`).

## 3. Architecture & Module Boundaries
- `src/main.rs`: CLI argument parsing, TTY detection (`std::io::IsTerminal`), `stdin` handling, output formatting (`human` | `ids` | `json`), exit codes. No business logic and no HTTP calls.
- `src/lib.rs`: protocol-agnostic domain types (`Mailbox`, `MailSummary`, `Mail`, `SearchQuery`, `FlagAction`, `ReadMode`, typed errors), configuration loading, and a minimal backend trait (`MailBackend`). No JMAP wire types exposed here.
- `src/backends/mod.rs` & `src/backends/jmap.rs`: isolated JMAP client (RFC 8620 session discovery, RFC 8621 requests, wire <-> domain mapping).

## 4. Configuration & Authentication
- **Precedence (field-by-field)**:
  1. Environment variables: `MAIL_CLI_URL`, `MAIL_CLI_TOKEN`
  2. Config file: `$XDG_CONFIG_HOME/mail-cli/config.toml` (fallback: `~/.config/mail-cli/config.toml`)
- **TOML schema**:
  ```toml
  url = "https://api.fastmail.com/jmap/session"
  token = "..."
  default_limit = 20
  ```
- **Auth**: `Authorization: Bearer <token>`.
- **JMAP session discovery**: `apiUrl`, `primaryAccounts["urn:ietf:params:jmap:mail"]`, `downloadUrl`, and `maxObjectsInSet` are resolved dynamically from the session response — never hardcoded.
- **Default limit**: `20` across both `list` and `search`, overridden by `default_limit` in `config.toml` and by `--limit` on the CLI.
- **Secrets**: `token` is never printed, logged, or included in error messages.

## 5. Unix Contract, Output Formats & Exit Codes
- **Global flags**: `--format <human|ids|json>` and `--json` (alias for `--format json`, mutually exclusive with `--format`).
- **Default output when `--format` is omitted**:
  - `stdout` is a TTY (`IsTerminal`) -> `human`
  - `stdout` is piped -> `ids` (one JMAP ID per line, `\n`-terminated, no headers or decorations)
  - Exception: `read` outputs message content (headers + plain text, or `--html` / `--raw`) even when piped, unless `--format json` is explicitly passed.
- **Streams**: `stdout` carries pure data only; all errors and diagnostics go to `stderr`.
- **Empty pipes**: when `flag` reads from a piped `stdin` with zero IDs, it exits `0` (no-op) so `search ... | flag ...` pipelines never fail on empty matches.
- **Exit codes**:
  - `0`: success (including empty-pipe no-op)
  - `1`: network, HTTP, or JMAP API error
  - `2`: usage / invalid arguments
  - `3`: configuration or authentication error (401/403)
  - `4`: resource not found (unknown mailbox or email)

## 6. MVP Commands

### `mail-cli mailboxes`
- Lists mailboxes with counters (`unread` / `total`), name, and role.
- `ids`: one mailbox ID per line.
- `json`: array of `{ id, name, role, unread, total }`.

### `mail-cli list [--mailbox INBOX] [--limit <n>] [--unread]`
- Lists recent emails sorted by `receivedAt` descending.
- `--mailbox` accepts a name, role (case-insensitive, e.g. `INBOX` -> role `inbox`), or ID.
- `--limit` defaults to `default_limit` (`20`), must be `> 0`.
- `ids`: one email ID per line.
- `json`: array of `MailSummary` (`id`, `threadId`, `mailboxIds`, `subject`, `from`, `receivedAt`, `keywords`, `preview`).

### `mail-cli read [id] [--raw | --html]`
- Accepts `<id>` as a positional argument or a single ID from `stdin` when piped (exit `2` if missing on TTY `stdin`, or if multiple IDs are provided).
- Default: essential headers (`From`, `To`, `Cc`, `Date`, `Subject`) plus plain-text body.
- `--html`: HTML body only (no conversion).
- `--raw`: raw RFC 5322 message via JMAP `downloadUrl`.
- `--raw` and `--html` are mutually exclusive.
- `--format json`: structured `Mail` object (with text/html body or `raw` depending on mode).

### `mail-cli search [query] [--sender <str>] [--subject <str>] [--mailbox <name>] [--unread] [--limit <n>]`
- Native JMAP filtering (`Email/query` + `Email/get` batched via `#ids` back-reference).
- `[query]` is optional whenever at least one filter flag is supplied.
- Mapping: `[query]` -> `text`, `--sender` -> `from`, `--subject` -> `subject`, `--mailbox` -> `inMailbox`, `--unread` -> `notKeyword: "$seen"`.
- Matching semantics follow RFC 8621 verbatim (native substring matching; no client-side glob expansion or `*` stripping).
- `--limit` defaults to `default_limit` (`20`), must be `> 0`.
- `ids`: one email ID per line.

### `mail-cli flag <flag> [ids...] [--remove]`
- Adds (or removes with `--remove`) a keyword/flag on one or more IDs passed as arguments or read from `stdin` (whitespace/newline-separated, blank lines ignored).
- Standard aliases:
  - `read` <-> `$seen` (`unread` inverts: add `unread` removes `$seen`; `--remove unread` adds `$seen`)
  - `flagged` / `star` <-> `$flagged`
  - `answered` <-> `$answered`
  - `draft` <-> `$draft`
  - `forwarded` <-> `$forwarded`
- Any other value (e.g. `bills`) is sent as a custom JMAP keyword (lowercased per RFC 8621).
- Batches `Email/set` calls to respect `maxObjectsInSet` from the session.
- `ids`: one updated email ID per line.
- `json`: `{ updated: [...], failed: [{ id, error }] }`.

## 7. Composition Examples
```sh
mail-cli search --sender x@example.com --subject "bill" | mail-cli flag bills
mail-cli list --unread --limit 1 | mail-cli read
mail-cli list --mailbox INBOX --format json
```

## 8. v2 Roadmap (Out of MVP)
- `mail-cli send` via `EmailSubmission/set` (no SMTP).
- Gmail API (REST) backend implementing the same backend trait.
- Additional mailbox operations (`move`, `archive`, `delete`).
