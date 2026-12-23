use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};
use mail_cli::backends::jmap::JmapClient;
use mail_cli::{
    Config, EmailAddress, Error, FlagAction, FlagResult, Mail, MailBackend, MailSummary, Mailbox,
    ReadMode, Result, SearchQuery,
};
use serde::Serialize;

#[derive(Debug, Parser)]
#[command(name = "mail-cli", version, about = "Composable Unix CLI for email")]
struct Cli {
    /// Output format (defaults to `human` on a TTY, `ids` when piped)
    #[arg(long, global = true, value_enum, conflicts_with = "json")]
    format: Option<OutputFormat>,

    /// Shorthand for `--format json`
    #[arg(long, global = true, conflicts_with = "format")]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum OutputFormat {
    Human,
    Ids,
    Json,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List mailboxes with unread and total counts
    Mailboxes,

    /// List recent emails
    List(ListArgs),

    /// Read a single email by ID (or from stdin)
    Read(ReadArgs),

    /// Search emails using native JMAP filtering
    Search(SearchArgs),

    /// Add or remove a flag/keyword on one or more emails
    Flag(FlagArgs),
}

#[derive(Debug, Args)]
struct ListArgs {
    /// Mailbox name, role, or ID
    #[arg(long, default_value = "INBOX")]
    mailbox: String,

    /// Maximum number of emails to return (defaults to config `default_limit`, or 20)
    #[arg(long)]
    limit: Option<usize>,

    /// Show only unread emails
    #[arg(long)]
    unread: bool,
}

#[derive(Debug, Args)]
struct ReadArgs {
    /// Email ID (reads from stdin when omitted and piped)
    id: Option<String>,

    /// Output raw RFC 5322 message
    #[arg(long, conflicts_with = "html")]
    raw: bool,

    /// Output HTML body only
    #[arg(long, conflicts_with = "raw")]
    html: bool,
}

#[derive(Debug, Args)]
struct SearchArgs {
    /// Free-text search query
    query: Option<String>,

    /// Filter by sender address or name
    #[arg(long)]
    sender: Option<String>,

    /// Filter by subject substring
    #[arg(long)]
    subject: Option<String>,

    /// Restrict search to a mailbox name, role, or ID
    #[arg(long)]
    mailbox: Option<String>,

    /// Match only unread emails
    #[arg(long)]
    unread: bool,

    /// Maximum number of emails to return (defaults to config `default_limit`, or 20)
    #[arg(long)]
    limit: Option<usize>,
}

#[derive(Debug, Args)]
struct FlagArgs {
    /// Flag alias or custom keyword to apply
    flag: String,

    /// Email IDs (reads from stdin when omitted and piped)
    ids: Vec<String>,

    /// Remove the flag/keyword instead of adding it
    #[arg(long)]
    remove: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(io::stderr(), "error: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let stdout_is_tty = io::stdout().is_terminal();
    let format = resolve_format(cli.format, cli.json, stdout_is_tty);
    let mut out = io::stdout().lock();

    match cli.command {
        Command::Mailboxes => {
            let backend = build_backend()?;
            let mailboxes = backend.mailboxes()?;
            write_mailboxes(&mut out, &mailboxes, format)
        }
        Command::List(args) => {
            if args.limit == Some(0) {
                return Err(Error::Usage("--limit must be greater than 0".to_string()));
            }
            let config = Config::load()?;
            let limit = resolve_limit(args.limit, config.default_limit)?;
            let backend = JmapClient::new(config);
            let emails = backend.list(Some(&args.mailbox), limit, args.unread)?;
            write_summaries(&mut out, &emails, format)
        }
        Command::Read(args) => {
            let id = resolve_single_id(args.id)?;
            let mode = if args.raw {
                ReadMode::Raw
            } else if args.html {
                ReadMode::Html
            } else {
                ReadMode::Text
            };
            let explicit_json = cli.json || matches!(cli.format, Some(OutputFormat::Json));
            let backend = build_backend()?;
            let mail = backend.read(&id, mode)?;
            write_mail(&mut out, &mail, mode, explicit_json)
        }
        Command::Search(args) => {
            let has_filter = args.query.is_some()
                || args.sender.is_some()
                || args.subject.is_some()
                || args.mailbox.is_some()
                || args.unread;
            if !has_filter {
                return Err(Error::Usage(
                    "search requires a query or at least one filter flag".to_string(),
                ));
            }
            if args.limit == Some(0) {
                return Err(Error::Usage("--limit must be greater than 0".to_string()));
            }
            let config = Config::load()?;
            let limit = resolve_limit(args.limit, config.default_limit)?;
            let backend = JmapClient::new(config);
            let query = SearchQuery {
                text: args.query,
                sender: args.sender,
                subject: args.subject,
                mailbox: args.mailbox,
                unread: args.unread,
                limit,
            };
            let emails = backend.search(&query)?;
            write_summaries(&mut out, &emails, format)
        }
        Command::Flag(args) => {
            let ids = resolve_batch_ids(args.ids)?;
            if ids.is_empty() {
                // Empty piped stdin is a valid no-op for composable pipelines.
                return Ok(());
            }
            let backend = build_backend()?;
            let action = FlagAction {
                flag: args.flag,
                remove: args.remove,
            };
            let result = backend.flag(&action, &ids)?;
            write_flag_result(&mut out, &result, format)
        }
    }
}

fn build_backend() -> Result<JmapClient> {
    let config = Config::load()?;
    Ok(JmapClient::new(config))
}

fn resolve_format(format: Option<OutputFormat>, json: bool, stdout_is_tty: bool) -> OutputFormat {
    if json {
        return OutputFormat::Json;
    }
    if let Some(fmt) = format {
        return fmt;
    }
    if stdout_is_tty {
        OutputFormat::Human
    } else {
        OutputFormat::Ids
    }
}

fn resolve_limit(cli_limit: Option<usize>, default_limit: usize) -> Result<usize> {
    let limit = cli_limit.unwrap_or(default_limit);
    if limit == 0 {
        return Err(Error::Usage("--limit must be greater than 0".to_string()));
    }
    Ok(limit)
}

fn read_stdin_ids() -> Result<Vec<String>> {
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .map_err(|err| Error::Usage(format!("failed to read stdin: {err}")))?;
    Ok(buf.split_whitespace().map(str::to_string).collect())
}

fn resolve_single_id(arg: Option<String>) -> Result<String> {
    if let Some(id) = arg {
        return Ok(id);
    }
    if io::stdin().is_terminal() {
        return Err(Error::Usage(
            "missing email ID (pass an argument or pipe an ID on stdin)".to_string(),
        ));
    }
    let ids = read_stdin_ids()?;
    match ids.as_slice() {
        [id] => Ok(id.clone()),
        [] => Err(Error::Usage("no email ID provided on stdin".to_string())),
        _ => Err(Error::Usage(
            "expected a single email ID on stdin for `read`".to_string(),
        )),
    }
}

fn resolve_batch_ids(args: Vec<String>) -> Result<Vec<String>> {
    if !args.is_empty() {
        return Ok(args);
    }
    if io::stdin().is_terminal() {
        return Err(Error::Usage(
            "missing email IDs (pass arguments or pipe IDs on stdin)".to_string(),
        ));
    }
    read_stdin_ids()
}

fn write_json<W: Write, T: Serialize>(out: &mut W, value: &T) -> Result<()> {
    serde_json::to_writer(&mut *out, value)
        .map_err(|err| Error::Api(format!("failed to serialize JSON output: {err}")))?;
    writeln!(out).map_err(|err| Error::Api(format!("failed to write stdout: {err}")))
}

fn write_mailboxes<W: Write>(
    out: &mut W,
    mailboxes: &[Mailbox],
    format: OutputFormat,
) -> Result<()> {
    match format {
        OutputFormat::Json => write_json(out, &mailboxes),
        OutputFormat::Ids => {
            for mb in mailboxes {
                writeln!(out, "{}", mb.id)
                    .map_err(|err| Error::Api(format!("failed to write stdout: {err}")))?;
            }
            Ok(())
        }
        OutputFormat::Human => {
            for mb in mailboxes {
                writeln!(out, "{}\t({}/{})", mb.name, mb.unread, mb.total)
                    .map_err(|err| Error::Api(format!("failed to write stdout: {err}")))?;
            }
            Ok(())
        }
    }
}

fn write_summaries<W: Write>(
    out: &mut W,
    emails: &[MailSummary],
    format: OutputFormat,
) -> Result<()> {
    match format {
        OutputFormat::Json => write_json(out, &emails),
        OutputFormat::Ids => {
            for mail in emails {
                writeln!(out, "{}", mail.id)
                    .map_err(|err| Error::Api(format!("failed to write stdout: {err}")))?;
            }
            Ok(())
        }
        OutputFormat::Human => {
            for mail in emails {
                let from = format_addresses(&mail.from);
                writeln!(
                    out,
                    "{}\t{}\t{}\t{}",
                    mail.id, mail.received_at, from, mail.subject
                )
                .map_err(|err| Error::Api(format!("failed to write stdout: {err}")))?;
            }
            Ok(())
        }
    }
}

fn write_mail<W: Write>(
    out: &mut W,
    mail: &Mail,
    mode: ReadMode,
    explicit_json: bool,
) -> Result<()> {
    if explicit_json {
        return write_json(out, mail);
    }

    let io_err = |err: io::Error| Error::Api(format!("failed to write stdout: {err}"));
    match mode {
        ReadMode::Raw => {
            if let Some(raw) = &mail.raw {
                write!(out, "{raw}").map_err(io_err)?;
            }
        }
        ReadMode::Html => {
            if let Some(html) = &mail.body_html {
                writeln!(out, "{html}").map_err(io_err)?;
            }
        }
        ReadMode::Text => {
            writeln!(out, "From: {}", format_addresses(&mail.from)).map_err(io_err)?;
            writeln!(out, "To: {}", format_addresses(&mail.to)).map_err(io_err)?;
            if !mail.cc.is_empty() {
                writeln!(out, "Cc: {}", format_addresses(&mail.cc)).map_err(io_err)?;
            }
            writeln!(out, "Date: {}", mail.received_at).map_err(io_err)?;
            writeln!(out, "Subject: {}", mail.subject).map_err(io_err)?;
            writeln!(out).map_err(io_err)?;
            if let Some(text) = &mail.body_text {
                writeln!(out, "{text}").map_err(io_err)?;
            }
        }
    }
    Ok(())
}

fn write_flag_result<W: Write>(
    out: &mut W,
    result: &FlagResult,
    format: OutputFormat,
) -> Result<()> {
    match format {
        OutputFormat::Json => write_json(out, result),
        OutputFormat::Ids => {
            for id in &result.updated {
                writeln!(out, "{id}")
                    .map_err(|err| Error::Api(format!("failed to write stdout: {err}")))?;
            }
            Ok(())
        }
        OutputFormat::Human => writeln!(
            out,
            "updated: {}, failed: {}",
            result.updated.len(),
            result.failed.len()
        )
        .map_err(|err| Error::Api(format!("failed to write stdout: {err}"))),
    }
}

fn format_addresses(addresses: &[EmailAddress]) -> String {
    addresses
        .iter()
        .map(|addr| match &addr.name {
            Some(name) if !name.is_empty() => format!("{name} <{}>", addr.email),
            _ => addr.email.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}
