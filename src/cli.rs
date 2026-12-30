use crate::auth::{self, Access};
use crate::client::Client;
use crate::envelope::Source;
use crate::error::{Error, Result};
use crate::follow::{self, Options};
use crate::input;
use crate::output::{self, Format};
use crate::policy::model::{self as policy, Decision, ResponseProblem};
use crate::server;
use crate::shorthand::model::{self as shorthand, Entry};
use clap::builder::NonEmptyStringValueParser;
use clap::error::ErrorKind;
use clap::{Args, CommandFactory, Parser, Subcommand};
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;

const ID: fn() -> NonEmptyStringValueParser = NonEmptyStringValueParser::new;

#[derive(Debug, Parser)]
#[command(
    name = "t3wire",
    version,
    about = "Stream T3 Code state as NDJSON and dispatch commands from headless frontends",
    disable_help_subcommand = true,
    subcommand_required = true,
    arg_required_else_help = true
)]
struct Cli {
    /// Format of single results; streams are always NDJSON
    #[arg(long, global = true, value_enum, default_value = "json")]
    output: Format,
    /// Log connection steps to standard error
    #[arg(long, global = true, overrides_with = "no_debug")]
    debug: bool,
    /// Do not log connection steps (default)
    #[arg(long, global = true, overrides_with = "debug")]
    no_debug: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
#[command(disable_help_subcommand = true)]
enum Command {
    /// Follow, read, and launch threads
    #[command(
        subcommand_required = true,
        arg_required_else_help = true,
        disable_help_subcommand = true
    )]
    Thread {
        #[command(subcommand)]
        command: ThreadCommand,
    },
    /// Follow and read the lists of projects and threads
    #[command(
        subcommand_required = true,
        arg_required_else_help = true,
        disable_help_subcommand = true
    )]
    Shell {
        #[command(subcommand)]
        command: ShellCommand,
    },
    /// Read server configuration and provider catalogs
    #[command(
        subcommand_required = true,
        arg_required_else_help = true,
        disable_help_subcommand = true
    )]
    Server {
        #[command(subcommand)]
        command: ServerCommand,
    },
    /// Follow one turn item
    #[command(
        subcommand_required = true,
        arg_required_else_help = true,
        disable_help_subcommand = true
    )]
    Item {
        #[command(subcommand)]
        command: ItemCommand,
    },
    /// Answer approvals and questions (needs an operate token)
    #[command(
        subcommand_required = true,
        arg_required_else_help = true,
        disable_help_subcommand = true
    )]
    Request {
        #[command(subcommand)]
        command: RequestCommand,
    },
    /// Send orchestration commands (needs an operate token)
    #[command(
        subcommand_required = true,
        arg_required_else_help = true,
        disable_help_subcommand = true
    )]
    Orchestration {
        #[command(subcommand)]
        command: OrchestrationCommand,
    },
}

#[derive(Debug, Subcommand)]
enum ThreadCommand {
    /// Stream one thread: its snapshot, then every update
    FollowEvents {
        #[command(flatten)]
        thread: ThreadArgs,
        /// Resume after this sequence instead of starting from a snapshot
        #[arg(long, value_name = "N")]
        after_sequence: Option<u64>,
        /// Snapshot collections to leave out, such as turnItems nodes
        #[arg(long, num_args = 1.., value_name = "COLLECTION", value_parser = ID())]
        omit_collections: Vec<String>,
        #[command(flatten)]
        stream: StreamArgs,
        #[command(flatten)]
        connection: ConnectionArgs,
    },
    /// Read one turn item in full, such as output that the stream omitted
    GetTurnItem {
        #[command(flatten)]
        thread: ThreadArgs,
        /// Turn item id
        #[arg(long, value_name = "ID", value_parser = ID())]
        item_id: String,
        #[command(flatten)]
        connection: ConnectionArgs,
    },
    /// Launch or resume a thread (needs an operate token)
    LaunchThread {
        /// Command fields with the server's own names; shorthand values are strings
        #[arg(long, value_name = "JSON|Key=Value,...|file://PATH")]
        payload: String,
        /// Command ID for safe retries of a single launch (default: a new UUID)
        #[arg(long, value_name = "ID", value_parser = ID())]
        command_id: Option<String>,
        #[command(flatten)]
        connection: ConnectionArgs,
    },
}

#[derive(Debug, Subcommand)]
enum ServerCommand {
    /// Read the server configuration, providers, and models
    GetConfig {
        #[command(flatten)]
        connection: ConnectionArgs,
    },
}

#[derive(Debug, Subcommand)]
enum ShellCommand {
    /// Stream projects and threads: a snapshot, then every change
    FollowUpdates {
        /// Resume after this sequence instead of starting from a snapshot
        #[arg(long, value_name = "N")]
        after_sequence: Option<u64>,
        /// Leave idle subagent threads out of snapshots (default)
        #[arg(long, overrides_with = "no_omit_idle_subagents")]
        omit_idle_subagents: bool,
        /// Include idle subagent threads in snapshots
        #[arg(long, overrides_with = "omit_idle_subagents")]
        no_omit_idle_subagents: bool,
        /// Leave older settled threads out of snapshots (default)
        #[arg(long, overrides_with = "no_omit_older_settled")]
        omit_older_settled: bool,
        /// Include older settled threads in snapshots
        #[arg(long, overrides_with = "omit_older_settled")]
        no_omit_older_settled: bool,
        #[command(flatten)]
        stream: StreamArgs,
        #[command(flatten)]
        connection: ConnectionArgs,
    },
    /// Read a thread together with its forks and subagents
    GetThreadFamily {
        #[command(flatten)]
        thread: ThreadArgs,
        #[command(flatten)]
        connection: ConnectionArgs,
    },
    /// Read settled threads that snapshots leave out, newest first
    GetOlderSettledThreads {
        /// Page start: NextCursor of the previous page, or settledAt=<ISO time>[,threadId=<ID>]
        #[arg(long, value_name = "CURSOR")]
        cursor: Option<String>,
        /// Page size; 0 counts the threads per project instead
        #[arg(long, value_name = "N", default_value = "50", value_parser = clap::value_parser!(u8).range(0..=50))]
        limit: u8,
        #[command(flatten)]
        connection: ConnectionArgs,
    },
}

#[derive(Debug, Subcommand)]
enum ItemCommand {
    /// Stream the output of one command until the command ends
    FollowOutput {
        #[command(flatten)]
        thread: ThreadArgs,
        /// Turn item id of the command
        #[arg(long, value_name = "ID", value_parser = ID())]
        item_id: String,
        #[command(flatten)]
        stream: StreamArgs,
        #[command(flatten)]
        connection: ConnectionArgs,
    },
}

#[derive(Debug, Subcommand)]
enum RequestCommand {
    /// Decide an approval, or answer questions
    RespondRequest {
        #[command(flatten)]
        thread: ThreadArgs,
        /// Runtime request id
        #[arg(long, value_name = "ID", value_parser = ID())]
        request_id: String,
        /// Approval decision: accept, accept-for-session, accept-always, decline or cancel
        #[arg(long, value_name = "DECISION", value_parser = parse_decision)]
        decision: Option<Decision>,
        /// Reason for the agent; only with --decision decline
        #[arg(long, value_name = "TEXT|file://PATH")]
        feedback: Option<String>,
        /// Answers by question id
        #[arg(long, value_name = "JSON|Key=Value,...|file://PATH")]
        answers: Option<String>,
        #[command(flatten)]
        connection: ConnectionArgs,
    },
    /// Dismiss a question without an answer
    DismissRequest {
        #[command(flatten)]
        thread: ThreadArgs,
        /// Runtime request id
        #[arg(long, value_name = "ID", value_parser = ID())]
        request_id: String,
        #[command(flatten)]
        connection: ConnectionArgs,
    },
}

#[derive(Debug, Subcommand)]
enum OrchestrationCommand {
    /// Send one frontend command with its payload unchanged
    DispatchCommand {
        /// Command type, such as thread.archive
        #[arg(long, value_name = "TYPE", value_parser = ID())]
        command_type: String,
        /// Command fields with the server's own names; shorthand values are strings
        #[arg(long, value_name = "JSON|Key=Value,...|file://PATH")]
        payload: String,
        /// Command id for retries of the same command (default: a new UUID)
        #[arg(long, value_name = "ID", value_parser = ID())]
        command_id: Option<String>,
        #[command(flatten)]
        connection: ConnectionArgs,
    },
}

#[derive(Debug, Args)]
struct ThreadArgs {
    /// Thread id
    #[arg(long, value_name = "ID", value_parser = ID())]
    thread_id: String,
}

#[derive(Debug, Args)]
struct StreamArgs {
    /// Reconnect and resume after a lost connection (default)
    #[arg(long, overrides_with = "no_reconnect")]
    reconnect: bool,
    /// Exit with 254 when the connection is lost
    #[arg(long, overrides_with = "reconnect")]
    no_reconnect: bool,
    /// Exit after this many entity, event, changed or output lines
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    max_events: Option<u64>,
}

#[derive(Debug, Args)]
#[command(next_help_heading = "Connection")]
struct ConnectionArgs {
    /// Server origin [env: T3_SERVER_URL] [default: the running local server]
    #[arg(long, value_name = "URL")]
    server_url: Option<String>,
    /// T3 Code data directory [env: T3CODE_HOME] [default: ~/.t3]
    #[arg(long, value_name = "DIR")]
    base_dir: Option<PathBuf>,
    /// File with the bearer token [env: T3_TOKEN]
    #[arg(long, value_name = "file://PATH")]
    token: Option<String>,
}

enum Action {
    Follow(Options),
    Call {
        access: Access,
        method: &'static str,
        payload: Value,
        /// The keys of the result envelope before `Result`.
        envelope: Map<String, Value>,
        /// The page size, for a result that continues with `NextCursor`.
        page: Option<u8>,
    },
}

fn parse_decision(text: &str) -> std::result::Result<Decision, String> {
    policy::parse_decision(text).ok_or_else(|| {
        "expected accept, accept-for-session, accept-always, decline or cancel".to_string()
    })
}

/// Turns a final `help` into `--help`, unless it is the value of an option.
fn rewrite_help(mut args: Vec<OsString>) -> Vec<OsString> {
    let [.., previous, last] = args.as_slice() else {
        return args;
    };
    if last == "help"
        && !previous
            .to_str()
            .and_then(|text| text.strip_prefix("--"))
            .is_some_and(|name| takes_value(&Cli::command(), name))
    {
        let end = args.len() - 1;
        args[end] = "--help".into();
    }
    args
}

fn takes_value(command: &clap::Command, name: &str) -> bool {
    command
        .get_arguments()
        .any(|arg| arg.get_long() == Some(name) && arg.get_action().takes_values())
        || command.get_subcommands().any(|sub| takes_value(sub, name))
}

pub fn run(args: Vec<OsString>) -> u8 {
    let cli = match Cli::try_parse_from(rewrite_help(args)) {
        Ok(cli) => cli,
        Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => {
            return match print(&e.to_string()) {
                Ok(()) => 0,
                Err(e) => report(&e),
            };
        }
        Err(e) => {
            eprint!("{e}");
            return policy::exit_code(policy::Outcome::Usage);
        }
    };
    match execute(cli) {
        Ok(()) => policy::exit_code(policy::Outcome::Success),
        Err(e) => report(&e),
    }
}

fn report(error: &Error) -> u8 {
    eprintln!("t3wire: {error}");
    error.exit_code()
}

/// Writes a complete text. A reader that has left is not an error.
fn print(text: &str) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(Error::internal(format!(
            "cannot write standard output: {e}"
        ))),
        _ => Ok(()),
    }
}

fn execute(cli: Cli) -> Result<()> {
    let (action, connection) = plan(cli.command)?;
    let access = match &action {
        Action::Follow(_) => Access::Read,
        Action::Call { access, .. } => *access,
    };
    let mut client = client(connection, access, cli.debug)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::internal(format!("cannot start the runtime: {e}")))?;
    match action {
        Action::Follow(options) => runtime.block_on(follow::follow(&mut client, options)),
        Action::Call {
            method,
            payload,
            mut envelope,
            page,
            ..
        } => {
            let result = runtime
                .block_on(client.call(method, payload))
                .inspect_err(|error| {
                    if cli.output == Format::Json
                        && !matches!(error, Error::Usage(_) | Error::Internal(_))
                    {
                        let _ = print(&format!("{}\n", error.line()));
                    }
                })?;
            if let Some(limit) = page {
                envelope.insert("NextCursor".into(), next_cursor(&result, limit).into());
            }
            envelope.insert("Result".into(), result);
            print(&output::render(&Value::Object(envelope), cli.output))
        }
    }
}

fn client(connection: ConnectionArgs, access: Access, debug: bool) -> Result<Client> {
    let server_url = connection
        .server_url
        .or_else(|| {
            std::env::var("T3_SERVER_URL")
                .ok()
                .filter(|url| !url.is_empty())
        })
        .map(|url| server::parse_server_url(&url))
        .transpose()?;
    let base_dir = server::base_dir(connection.base_dir)?;
    let token = auth::explicit_token(connection.token.as_deref())?;
    Client::new(server_url, base_dir, access, token, debug)
}

/// Checks and loads every parameter before anything is sent.
fn plan(command: Command) -> Result<(Action, ConnectionArgs)> {
    let follow = |source: Source, after_sequence: Option<u64>, stream: StreamArgs| {
        Action::Follow(Options {
            source,
            after_sequence,
            reconnect: !stream.no_reconnect,
            max_events: stream.max_events,
        })
    };
    let read = |method, payload, envelope: Value| Action::Call {
        access: Access::Read,
        method,
        payload,
        envelope: into_map(envelope),
        page: None,
    };
    Ok(match command {
        Command::Thread {
            command:
                ThreadCommand::FollowEvents {
                    thread: ThreadArgs { thread_id },
                    after_sequence,
                    omit_collections,
                    stream,
                    connection,
                },
        } => (
            follow(
                Source::Thread {
                    thread_id,
                    omit_collections,
                },
                after_sequence,
                stream,
            ),
            connection,
        ),
        Command::Thread {
            command:
                ThreadCommand::GetTurnItem {
                    thread: ThreadArgs { thread_id },
                    item_id,
                    connection,
                },
        } => (
            read(
                "orchestration.getTurnItem",
                json!({"threadId": thread_id, "itemId": item_id}),
                json!({"ThreadId": thread_id, "ItemId": item_id}),
            ),
            connection,
        ),
        Command::Thread {
            command:
                ThreadCommand::LaunchThread {
                    payload,
                    command_id: explicit_id,
                    connection,
                },
        } => {
            input::check_stdin(&[Some(&payload), connection.token.as_deref()])?;
            let mut payload = input::object("--payload", &payload)?;
            let command_id = resolve_command_id(&payload, explicit_id)?;
            payload.insert("commandId".into(), command_id.clone());
            (
                Action::Call {
                    access: Access::Write,
                    method: "orchestration.launchThread",
                    payload: Value::Object(payload),
                    envelope: into_map(json!({"CommandId": command_id})),
                    page: None,
                },
                connection,
            )
        }
        Command::Server {
            command: ServerCommand::GetConfig { connection },
        } => (read("server.getConfig", json!({}), json!({})), connection),
        Command::Shell {
            command:
                ShellCommand::FollowUpdates {
                    after_sequence,
                    no_omit_idle_subagents,
                    no_omit_older_settled,
                    stream,
                    connection,
                    ..
                },
        } => (
            follow(
                Source::Shell {
                    omit_idle_subagents: !no_omit_idle_subagents,
                    omit_older_settled: !no_omit_older_settled,
                },
                after_sequence,
                stream,
            ),
            connection,
        ),
        Command::Shell {
            command:
                ShellCommand::GetThreadFamily {
                    thread: ThreadArgs { thread_id },
                    connection,
                },
        } => (
            read(
                "orchestration.getThreadFamily",
                json!({"threadId": thread_id}),
                json!({"ThreadId": thread_id}),
            ),
            connection,
        ),
        Command::Shell {
            command:
                ShellCommand::GetOlderSettledThreads {
                    cursor,
                    limit,
                    connection,
                },
        } => {
            input::check_stdin(&[cursor.as_deref(), connection.token.as_deref()])?;
            // Times are ISO 8601 text, so this one lies after every settled thread.
            let before = match cursor {
                Some(cursor) => Value::Object(input::object("--cursor", &cursor)?),
                None => json!({"settledAt": "9999-12-31T23:59:59.999Z"}),
            };
            let action = Action::Call {
                access: Access::Read,
                method: "orchestration.getOlderSettledThreads",
                payload: json!({"before": before, "limit": limit}),
                envelope: Map::new(),
                page: Some(limit),
            };
            (action, connection)
        }
        Command::Item {
            command:
                ItemCommand::FollowOutput {
                    thread: ThreadArgs { thread_id },
                    item_id,
                    stream,
                    connection,
                },
        } => (
            follow(Source::Output { thread_id, item_id }, None, stream),
            connection,
        ),
        Command::Request {
            command:
                RequestCommand::RespondRequest {
                    thread: ThreadArgs { thread_id },
                    request_id,
                    decision,
                    feedback,
                    answers,
                    connection,
                },
        } => {
            match policy::check_response(decision, feedback.is_some(), answers.is_some()) {
                None => {}
                Some(ResponseProblem::Empty) => {
                    return Err(Error::usage("give --decision or --answers"));
                }
                Some(ResponseProblem::DecisionWithAnswers) => {
                    return Err(Error::usage("--decision and --answers exclude each other"));
                }
                Some(ResponseProblem::FeedbackWithoutDecline) => {
                    return Err(Error::usage("--feedback needs --decision decline"));
                }
            }
            input::check_stdin(&[
                feedback.as_deref(),
                answers.as_deref(),
                connection.token.as_deref(),
            ])?;
            let mut payload = into_map(json!({"threadId": thread_id, "requestId": request_id}));
            if let Some(decision) = decision {
                payload.insert("decision".into(), policy::decision_wire(decision).into());
            }
            if let Some(feedback) = feedback {
                payload.insert(
                    "feedback".into(),
                    input::text("--feedback", &feedback)?.into(),
                );
            }
            if let Some(answers) = answers {
                payload.insert(
                    "answers".into(),
                    input::object("--answers", &answers)?.into(),
                );
            }
            (
                dispatch("runtime-request.respond", payload, None)?,
                connection,
            )
        }
        Command::Request {
            command:
                RequestCommand::DismissRequest {
                    thread: ThreadArgs { thread_id },
                    request_id,
                    connection,
                },
        } => {
            let payload = into_map(json!({"threadId": thread_id, "requestId": request_id}));
            (
                dispatch("thread.user-input.dismiss", payload, None)?,
                connection,
            )
        }
        Command::Orchestration {
            command:
                OrchestrationCommand::DispatchCommand {
                    command_type,
                    payload,
                    command_id,
                    connection,
                },
        } => {
            input::check_stdin(&[Some(&payload), connection.token.as_deref()])?;
            if !policy::is_frontend_command(&command_type) {
                return Err(Error::usage(format!(
                    "--command-type {command_type} is not one of: {}",
                    policy::frontend_commands().join(", ")
                )));
            }
            let payload = input::object("--payload", &payload)?;
            (dispatch(&command_type, payload, command_id)?, connection)
        }
    })
}

fn into_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("an object literal"),
    }
}

/// Chooses the command id. Values the payload already has must agree.
fn resolve_command_id(payload: &Map<String, Value>, command_id: Option<String>) -> Result<Value> {
    match (command_id, payload.get("commandId")) {
        (Some(id), Some(value)) if value != &id => Err(Error::usage(
            "--payload has another commandId than --command-id",
        )),
        (None, Some(value)) => Ok(value.clone()),
        (Some(id), _) => Ok(id.into()),
        (None, None) => Ok(uuid::Uuid::new_v4().to_string().into()),
    }
}

/// Completes a command with its type and id. Values the payload already has must agree.
fn dispatch(
    command_type: &str,
    payload: Map<String, Value>,
    command_id: Option<String>,
) -> Result<Action> {
    if payload
        .get("type")
        .is_some_and(|value| value != command_type)
    {
        return Err(Error::usage(
            "--payload has another type than --command-type",
        ));
    }
    let command_id = resolve_command_id(&payload, command_id)?;
    let mut command = Map::new();
    command.insert("type".into(), command_type.into());
    command.insert("commandId".into(), command_id.clone());
    command.extend(payload);
    Ok(Action::Call {
        access: Access::Write,
        method: "orchestration.dispatchCommand",
        payload: Value::Object(command),
        envelope: into_map(json!({"CommandType": command_type, "CommandId": command_id})),
        page: None,
    })
}

/// The `--cursor` of the page after this one, or `None` when the page is not full.
fn next_cursor(result: &Value, limit: u8) -> Option<String> {
    let threads = result["threads"].as_array()?;
    if limit == 0 || threads.len() < usize::from(limit) {
        return None;
    }
    let last = threads.last()?;
    let entry = |key: &str, value: &Value| {
        Some(Entry {
            key: key.into(),
            value: value.as_str()?.into(),
        })
    };
    Some(shorthand::render_shorthand(vec![
        entry("settledAt", &last["settledAt"])?,
        entry("threadId", &last["id"])?,
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_tree_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn a_final_help_becomes_the_flag_unless_it_is_a_value() {
        let rewrite = |args: &[&str]| {
            rewrite_help(args.iter().map(OsString::from).collect())
                .last()
                .unwrap()
                .clone()
        };
        assert_eq!(rewrite(&["t3wire", "help"]), "--help");
        assert_eq!(
            rewrite(&["t3wire", "thread", "follow-events", "help"]),
            "--help"
        );
        assert_eq!(
            rewrite(&["t3wire", "shell", "follow-updates", "--reconnect", "help"]),
            "--help"
        );
        assert_eq!(
            rewrite(&["t3wire", "thread", "follow-events", "--thread-id", "help"]),
            "help"
        );
        assert_eq!(rewrite(&["t3wire", "--output", "help"]), "help");
    }

    #[test]
    fn full_pages_continue_after_their_last_thread() {
        let page = json!({"threads": [
            {"id": "a", "settledAt": "2026-01-02T00:00:00.000Z"},
            {"id": "b,c", "settledAt": "2026-01-01T00:00:00.000Z"}]});
        let cursor = next_cursor(&page, 2).unwrap();
        assert_eq!(cursor, "settledAt=2026-01-01T00:00:00.000Z,threadId=b\\,c");
        assert_eq!(
            Value::Object(input::object("--cursor", &cursor).unwrap()),
            json!({"settledAt": "2026-01-01T00:00:00.000Z", "threadId": "b,c"})
        );
        assert_eq!(next_cursor(&page, 3), None);
        assert_eq!(next_cursor(&page, 0), None);
    }
}
