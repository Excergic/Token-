mod cli;
mod conversation;
mod llm;
mod policy;
mod runtime;
mod sandbox;
mod secrets;
mod session;
mod subagent;
mod tools;
mod tui;

use clap::Parser;
use std::error::Error;
use std::process;
use std::time::Duration;

use cli::Cli;
use llm::{LlmClient, resolve_api_mode};
use runtime::AgentRuntime;
use sandbox::SandboxPolicy;
use session::SessionStore;

fn main() {
    // Load .env (if any) before the provider's key is read from the
    // environment. A real env var set in the shell still wins over the file.
    let _ = dotenvy::dotenv();

    match run(&Cli::parse()) {
        Ok(response) => {
            if !response.is_empty() {
                println!("{response}");
            }
        }
        Err(err) => {
            eprintln!("error: {err}");
            process::exit(1);
        }
    }
}

/// Composition root: resolve what to talk to, wire it up, run one task.
fn run(cli: &Cli) -> Result<String, Box<dyn Error>> {
    let base_url = cli.base_url();
    let api_mode = resolve_api_mode(cli.api_mode, &base_url);
    let api_key = cli.api_key()?;
    let llm = LlmClient::new(base_url.clone(), api_key.clone(), cli.model(), api_mode);
    let root = std::env::current_dir()?;

    let backend = sandbox::select(cli.sandbox);
    if !cli.no_exec && backend == sandbox::Backend::None && cli.sandbox != sandbox::SandboxMode::Off
    {
        // Never let the user believe in a boundary that is not there.
        eprintln!("! no sandbox available on this platform; commands run unconfined");
    }

    // One recipe for the tools a run gets, so a sub-agent is confined exactly
    // as its parent is: same sandbox, same network rule, same timeout.
    let exec = (!cli.no_exec).then(|| {
        (
            Duration::from_secs(cli.exec_timeout),
            backend,
            SandboxPolicy::new(cli.sandbox, &root, cli.allow_network),
        )
    });
    let base = {
        let root = root.clone();
        let max_tool_output = cli.max_tool_output;
        let exec = exec.clone();
        move |llm: LlmClient| {
            let runtime = AgentRuntime::new(llm, root.clone(), max_tool_output);
            match exec.clone() {
                Some((timeout, backend, policy)) => runtime.with_exec(timeout, backend, policy),
                None => runtime,
            }
        }
    };

    let mut runtime =
        AgentRuntime::new(llm, root.clone(), cli.max_tool_output).with_auto_approve(cli.yes);
    if let Some((timeout, backend, policy)) = exec {
        runtime = runtime.with_exec(timeout, backend, policy);
    }
    if cli.subagents {
        // The child gets no `agent` tool and no session store: delegation is
        // one level deep, and only the parent's transcript is recorded.
        // Approval is not configured here because the child asks through
        // its parent's approver.
        let model = cli.model();
        let quiet = cli.tui;
        runtime = runtime.with_subagents(Box::new(move || {
            let llm = LlmClient::new(base_url.clone(), api_key.clone(), model.clone(), api_mode);
            base(llm).into_subagent(quiet)
        }));
    }
    if !cli.no_session {
        runtime = runtime.with_sessions(SessionStore::open(&cli.session_db())?, cli.resume);
    }

    if cli.tui {
        let task = cli.task();
        let first = match task.is_empty() {
            true => None,
            false => Some(task),
        };
        tui::launch(
            runtime,
            tui::SessionMeta {
                model: cli.model(),
                sandbox: match cli.sandbox {
                    sandbox::SandboxMode::Off => "off",
                    sandbox::SandboxMode::ReadOnly => "read-only",
                    sandbox::SandboxMode::WorkspaceWrite => "workspace-write",
                }
                .to_string(),
            },
            first,
        )?;
        return Ok(String::new());
    }

    Ok(runtime.run(&cli.task())?)
}
