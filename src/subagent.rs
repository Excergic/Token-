//! The `agent` tool: hand one task to a fresh run and get its answer back.
//!
//! A sub-agent is another `AgentRuntime` with an empty conversation. It is a
//! `Tool` like any other, so the spec the model sees and the code that runs
//! are one object, and `tools.rs` still knows nothing about conversations.
//!
//! What it may do is decided by the composition root, which builds each child
//! through `Spawn`. What it may change is decided by the user: the child asks
//! through the parent's approver, so `--yes`, "Allow Always" and the concerns
//! that override both apply to its work exactly as to the parent's.

use serde::Deserialize;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::runtime::AgentRuntime;
use crate::tools::{Approval, Tool, ToolError, ToolSpec};

/// Builds one child run. Called once per `agent` call, so no state carries
/// from one delegated task to the next.
pub type Spawn = Box<dyn Fn() -> AgentRuntime + Send>;

pub struct AgentTool {
    spawn: Spawn,
    /// The parent's, so an interrupt stops the child too.
    cancel: Arc<AtomicBool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentArgs {
    task: String,
}

impl AgentTool {
    pub fn new(spawn: Spawn, cancel: Arc<AtomicBool>) -> Self {
        Self { spawn, cancel }
    }
}

impl Tool for AgentTool {
    fn name(&self) -> &'static str {
        "agent"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "agent",
            description: "Hand one self-contained task to a new agent and get its final answer \
back as this tool's result. It starts with an empty conversation and sees nothing of this \
one, so the task must say everything it needs: the goal, the files involved, and what to \
report. It has the same tools as you except this one. Every change it makes is shown to the \
user for approval, as yours are. Use it for a separate piece of work whose details you do \
not need to keep, such as surveying several files and summarising them.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "task": {
                        "type": "string",
                        "description": "The complete task for the sub-agent, written so it can \
            be done without this conversation."
                    }
                },
                "required": ["task"],
                "additionalProperties": false
            }),
        }
    }

    /// Never reached through the registry, which calls `call_approved`. A
    /// child with no approver could not ask about anything, so refusing is
    /// the only honest answer here.
    fn call(&self, arguments: &str, root: &Path) -> Result<String, ToolError> {
        self.call_approved(arguments, root, &mut |_| false)
    }

    fn call_approved(
        &self,
        arguments: &str,
        _root: &Path,
        approve: &mut dyn FnMut(&Approval) -> bool,
    ) -> Result<String, ToolError> {
        let args = parse(arguments)?;
        let child = (self.spawn)().share_cancel(Arc::clone(&self.cancel));
        child
            .run_delegated(&args.task, approve)
            .map_err(|err| ToolError::Agent(err.to_string()))
    }
}

fn parse(arguments: &str) -> Result<AgentArgs, ToolError> {
    serde_json::from_str(arguments).map_err(ToolError::InvalidArguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_a_task() {
        let args = parse(r#"{"task":"summarise src/policy.rs"}"#).unwrap();
        assert_eq!(args.task, "summarise src/policy.rs");
    }

    #[test]
    fn rejects_invented_arguments() {
        // The model reaches for `context` or `tools` when it wants to steer
        // the child; the rejection is what teaches it the task is the whole
        // interface.
        assert!(matches!(
            parse(r#"{"task":"x","tools":["read_file"]}"#),
            Err(ToolError::InvalidArguments(_))
        ));
        assert!(matches!(parse("{}"), Err(ToolError::InvalidArguments(_))));
    }

    #[test]
    fn the_spec_forbids_extra_fields() {
        let tool = AgentTool::new(Box::new(|| unreachable!()), Arc::default());
        let spec = tool.spec();
        assert_eq!(spec.name, tool.name());
        assert_eq!(spec.parameters["additionalProperties"], json!(false));
        assert_eq!(spec.parameters["required"], json!(["task"]));
    }

    #[test]
    fn bad_arguments_never_start_a_child() {
        let tool = AgentTool::new(
            Box::new(|| panic!("a child was built for a malformed call")),
            Arc::default(),
        );
        let err = tool
            .call_approved(r#"{"goal":"x"}"#, Path::new("."), &mut |_| true)
            .unwrap_err();
        assert!(matches!(err, ToolError::InvalidArguments(_)));
    }
}
