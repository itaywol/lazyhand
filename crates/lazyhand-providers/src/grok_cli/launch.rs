use std::path::Path;

use tokio::process::Command;

pub(crate) const GROK_DISALLOWED_TOOLS: &str = "run_terminal_command,read_file,search_replace,list_dir,grep,kill_command_or_subagent,todo_write,get_command_or_subagent_output,spawn_subagent,scheduler_create,scheduler_delete,scheduler_list,monitor,workflow,enter_plan_mode,exit_plan_mode,ask_user_question,send_feedback,web_fetch,image_gen,image_edit,image_to_video,reference_to_video,write,update_goal";

const CURSOR_ROUTE_UNSUPPORTED_TOOLS: &[&str] = &[
    "get_command_or_subagent_output",
    "scheduler_create",
    "scheduler_delete",
    "scheduler_list",
    "monitor",
    "workflow",
    "enter_plan_mode",
    "exit_plan_mode",
];

pub(crate) const CURSOR_MANAGED_GROK_MODEL: &str = "grok-4.7";
pub(crate) const GROK_SYSTEM_PROMPT_MODEL: &str = "grok-4";

fn cursor_managed_inference() -> bool {
    std::env::var("CURSOR_API_KEY")
        .ok()
        .is_some_and(|value| !value.trim().is_empty())
}

fn grok_model_id(model: &str) -> &str {
    let trimmed = model.trim();
    if trimmed.is_empty() || trimmed == "grok" {
        if cursor_managed_inference() {
            CURSOR_MANAGED_GROK_MODEL
        } else {
            "grok"
        }
    } else {
        trimmed
    }
}

pub fn system_prompt_override_applies(model: &str) -> bool {
    grok_model_id(model) != CURSOR_MANAGED_GROK_MODEL
}

pub fn prompt_with_system(system: &str, user: &str) -> String {
    let system = system.trim();
    if system.is_empty() {
        user.to_string()
    } else {
        format!("{system}\n\n{user}")
    }
}

pub fn disallowed_tools_for_route(cursor_route: bool) -> String {
    if !cursor_route {
        return GROK_DISALLOWED_TOOLS.to_string();
    }
    GROK_DISALLOWED_TOOLS
        .split(',')
        .filter(|tool| !CURSOR_ROUTE_UNSUPPORTED_TOOLS.contains(tool))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn max_turns_reached(text: &str) -> bool {
    text.to_ascii_lowercase().contains("max turns reached")
}

pub fn system_prompt_override_rejected(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("replaced system prompt does not apply")
        || (lower.contains("system-prompt-override") && lower.contains("does not apply"))
}

pub fn apply_model_arg(cmd: &mut Command, model: &str) {
    if !model.is_empty() && model != "grok" {
        cmd.arg("-m").arg(model);
    }
}

pub fn apply_isolated_env(cmd: &mut Command, grok_home: &Path) {
    if let Ok(path) = std::env::var("PATH") {
        cmd.env("PATH", path);
    }
    if let Some(home) = std::env::var_os("HOME") {
        cmd.env("HOME", home);
    }
    cmd.env("GROK_HOME", grok_home);
    cmd.env(
        "TERM",
        std::env::var("TERM").unwrap_or_else(|_| "dumb".into()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_route_filters_unsupported_tools_and_folds_system_prompt() {
        let tools = GROK_DISALLOWED_TOOLS;
        assert!(tools.contains("run_terminal_command"));
        let folded = prompt_with_system("Stay inside Lazyhand.", "Do the task.");
        assert!(folded.starts_with("Stay inside Lazyhand."));
        assert!(folded.contains("Do the task."));
        assert!(max_turns_reached("Error: max turns reached"));
        assert!(system_prompt_override_rejected(
            "This session's replaced system prompt does not apply to grok-4.7"
        ));
        let filtered = CURSOR_ROUTE_UNSUPPORTED_TOOLS
            .iter()
            .all(|tool| GROK_DISALLOWED_TOOLS.split(',').any(|item| item == *tool));
        assert!(filtered);
    }
}
