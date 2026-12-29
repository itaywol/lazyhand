use std::io::{self, IsTerminal, Write};
use std::time::Duration;

use serde_json::Value;
use tokio::time::timeout;

use crate::approval::parse_approval_choice;
use crate::{
    ApprovalDecision, ApprovalOutcome, InputKind, InputSpec, InputStatus, InteractionPayload,
    InteractionResponse, PlanDecision, StepDebugAction,
};

pub(crate) async fn request(
    req: crate::InteractionRequest,
    deadline: Duration,
    personal: bool,
) -> InteractionResponse {
    let project_access = req.project_access.is_some();
    match req.payload {
        InteractionPayload::Approval {
            request,
            allow_persist,
        } => {
            if !io::stdin().is_terminal() {
                return ApprovalDecision::once(ApprovalOutcome::Denied).into();
            }
            let summary = match &request.action {
                Some(a) => format!("{} ({})", a.kind(), a.target_summary()),
                None => format!("{:?}", request.kind),
            };
            let remember = if personal && allow_persist {
                " / [p] remember for this workflow and project"
            } else {
                ""
            };
            let prompt = format!(
                "[lazyhand approval] Allow {summary}?\n  Reason: {}\n  [y]es once / [a]lways (this run){remember} / [n]o: ",
                request.reason
            );
            let decision = match timeout(deadline, read_line(&prompt, false)).await {
                Err(_) => ApprovalDecision::once(ApprovalOutcome::Timeout),
                Ok(Ok(Some(line))) if !remember.is_empty() && line.trim() == "p" => {
                    ApprovalDecision {
                        persist: Some(crate::PersistTarget::Personal),
                        ..ApprovalDecision::approved(crate::ApprovalScope::Run)
                    }
                }
                Ok(Ok(Some(line))) => parse_approval_choice(&line),
                _ => ApprovalDecision::once(ApprovalOutcome::Denied),
            };
            decision.into()
        }
        InteractionPayload::UserInput { prompt, input } => {
            if !io::stdin().is_terminal() {
                return InteractionResponse::unanswered(InputStatus::Unavailable);
            }
            let suffix = match input.kind {
                InputKind::Text => String::new(),
                InputKind::Confirm => " [y/n]".into(),
                InputKind::Choice if project_access => {
                    format!("\n  [{}]", input.options.join("] / ["))
                }
                InputKind::Choice => format!(" [{}]", input.options.join(" / ")),
            };
            let hint = match &input.default {
                Some(Value::String(text)) if project_access && !input.secret => {
                    format!(" (default: {text})")
                }
                Some(value) if !input.secret => format!(" (default: {value})"),
                _ => String::new(),
            };
            let title = if project_access {
                "project access"
            } else {
                "input"
            };
            let prompt = format!("[lazyhand {title}] {prompt}{suffix}{hint}: ");
            match timeout(deadline, read_line(&prompt, input.secret)).await {
                Err(_) => InteractionResponse::closed(false, true),
                Ok(Err(_)) => InteractionResponse::closed(false, false),
                Ok(Ok(None)) => InteractionResponse::unanswered(InputStatus::Cancelled),
                Ok(Ok(Some(line))) => parse_answer(&input, line),
            }
        }
        InteractionPayload::PlanReview {
            title,
            summary,
            content,
            path_hint,
        } => {
            if !io::stdin().is_terminal() {
                return InteractionResponse::closed_for(
                    &InteractionPayload::PlanReview {
                        title: title.clone(),
                        summary: summary.clone(),
                        content: content.clone(),
                        path_hint: path_hint.clone(),
                    },
                    false,
                );
            }
            eprintln!("[lazyhand plan] {title}");
            if let Some(summary) = &summary {
                eprintln!("  {summary}");
            }
            if let Some(path) = &path_hint {
                eprintln!("  save hint: {path}");
            }
            let mut content = content;
            loop {
                eprintln!("{content}");
                match timeout(
                    deadline,
                    read_line(
                        "[lazyhand plan] [a]ccept / [e]dit / [s]ave / [d]eny [reason]: ",
                        false,
                    ),
                )
                .await
                {
                    Err(_) => {
                        return InteractionResponse::closed_for(
                            &InteractionPayload::PlanReview {
                                title,
                                summary,
                                content,
                                path_hint,
                            },
                            true,
                        );
                    }
                    Ok(Ok(Some(line))) => {
                        let trimmed = line.trim();
                        if trimmed.eq_ignore_ascii_case("e") || trimmed.eq_ignore_ascii_case("edit")
                        {
                            match edit_text(&content, ".md") {
                                Ok(edited) => content = edited,
                                Err(err) => eprintln!("  {err}"),
                            }
                            continue;
                        }
                        if trimmed.eq_ignore_ascii_case("s") || trimmed.eq_ignore_ascii_case("save")
                        {
                            let path = path_hint.clone().unwrap_or_else(|| "plans/plan.md".into());
                            if let Some(parent) = std::path::Path::new(&path).parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            match std::fs::write(&path, &content) {
                                Ok(()) => eprintln!("  saved {path}"),
                                Err(err) => eprintln!("  save failed: {err}"),
                            }
                            continue;
                        }
                        if trimmed.eq_ignore_ascii_case("a")
                            || trimmed.eq_ignore_ascii_case("accept")
                        {
                            return InteractionResponse::PlanReview {
                                decision: PlanDecision::Accept,
                                content,
                                feedback: None,
                                source: None,
                            };
                        }
                        let feedback = trimmed
                            .strip_prefix("d ")
                            .or_else(|| trimmed.strip_prefix("deny "))
                            .or_else(|| {
                                (!trimmed.eq_ignore_ascii_case("d")
                                    && !trimmed.eq_ignore_ascii_case("deny"))
                                .then_some(trimmed)
                            })
                            .map(str::trim)
                            .filter(|text| !text.is_empty())
                            .map(str::to_string);
                        return InteractionResponse::PlanReview {
                            decision: PlanDecision::Deny,
                            content,
                            feedback,
                            source: None,
                        };
                    }
                    _ => {
                        return InteractionResponse::PlanReview {
                            decision: PlanDecision::Deny,
                            content,
                            feedback: None,
                            source: None,
                        };
                    }
                }
            }
        }
        InteractionPayload::StepDebug { name, input, prior } => {
            if !io::stdin().is_terminal() {
                return InteractionResponse::StepDebug {
                    action: StepDebugAction::Abort,
                    note: None,
                    source: None,
                };
            }
            eprintln!("[lazyhand debug] step `{name}`");
            if let Some(input) = &input {
                eprintln!("  input: {input}");
            }
            eprintln!("  prior: {prior}");
            loop {
                match timeout(
                    deadline,
                    read_line(
                        "[lazyhand debug] [c]ontinue / [e]dit / [o]verride JSON / [s]kip / [a]bort: ",
                        false,
                    ),
                )
                .await
                {
                    Err(_) => {
                        return InteractionResponse::StepDebug {
                            action: StepDebugAction::Abort,
                            note: None,
                            source: None,
                        };
                    }
                    Ok(Ok(Some(line))) => match parse_debug(&line, input.as_ref()) {
                        DebugParse::Done(response) => return response,
                        DebugParse::Retry(message) => {
                            eprintln!("  {message}");
                        }
                    },
                    _ => {
                        return InteractionResponse::StepDebug {
                            action: StepDebugAction::Abort,
                            note: None,
                            source: None,
                        };
                    }
                }
            }
        }
    }
}

enum DebugParse {
    Done(InteractionResponse),
    Retry(String),
}

fn parse_debug(line: &str, original: Option<&Value>) -> DebugParse {
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("c")
        || trimmed.eq_ignore_ascii_case("continue")
    {
        return DebugParse::Done(InteractionResponse::StepDebug {
            action: StepDebugAction::Continue,
            note: None,
            source: None,
        });
    }
    if trimmed.eq_ignore_ascii_case("s") || trimmed.eq_ignore_ascii_case("skip") {
        return DebugParse::Done(InteractionResponse::StepDebug {
            action: StepDebugAction::Skip { value: None },
            note: None,
            source: None,
        });
    }
    if trimmed.eq_ignore_ascii_case("e") || trimmed.eq_ignore_ascii_case("edit") {
        let initial = original
            .map(|value| serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".into()))
            .unwrap_or_else(|| "null".into());
        return match edit_text(&initial, ".json") {
            Ok(edited) => match serde_json::from_str(&edited) {
                Ok(value) => DebugParse::Done(InteractionResponse::StepDebug {
                    action: StepDebugAction::Override { value },
                    note: None,
                    source: None,
                }),
                Err(_) => DebugParse::Retry("invalid JSON; original input kept".into()),
            },
            Err(err) => DebugParse::Retry(err),
        };
    }
    if let Some(json) = trimmed
        .strip_prefix("o ")
        .or_else(|| trimmed.strip_prefix("override "))
    {
        return match serde_json::from_str(json) {
            Ok(value) => DebugParse::Done(InteractionResponse::StepDebug {
                action: StepDebugAction::Override { value },
                note: None,
                source: None,
            }),
            Err(_) => DebugParse::Retry("invalid override JSON; original input kept".into()),
        };
    }
    if original.is_some() && trimmed.starts_with('{') {
        return match serde_json::from_str(trimmed) {
            Ok(value) => DebugParse::Done(InteractionResponse::StepDebug {
                action: StepDebugAction::Override { value },
                note: None,
                source: None,
            }),
            Err(_) => DebugParse::Retry("invalid JSON; original input kept".into()),
        };
    }
    DebugParse::Done(InteractionResponse::StepDebug {
        action: StepDebugAction::Abort,
        note: None,
        source: None,
    })
}

fn edit_text(initial: &str, suffix: &str) -> Result<String, String> {
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "vi".into());
    let mut parts = editor.split_whitespace();
    let program = parts.next().ok_or_else(|| "empty editor".to_string())?;
    let dir = std::env::temp_dir().join("lazyhand-editor");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("lazyhand-edit{suffix}"));
    std::fs::write(&path, initial).map_err(|e| e.to_string())?;
    let status = std::process::Command::new(program)
        .args(parts)
        .arg(&path)
        .status()
        .map_err(|e| format!("cannot start {editor}: {e}"))?;
    if !status.success() {
        return Err(format!("editor exited with {status}"));
    }
    std::fs::read_to_string(&path).map_err(|e| e.to_string())
}

fn parse_answer(input: &InputSpec, line: String) -> InteractionResponse {
    let value = if line.is_empty()
        && let Some(default) = &input.default
    {
        default.clone()
    } else {
        match input.kind {
            InputKind::Text => Value::String(line),
            InputKind::Confirm => match line.trim().to_ascii_lowercase().as_str() {
                "yes" | "y" | "true" => Value::Bool(true),
                "no" | "n" | "false" => Value::Bool(false),
                _ => return InteractionResponse::unanswered(InputStatus::Cancelled),
            },
            InputKind::Choice if input.options.contains(&line) => Value::String(line),
            InputKind::Choice => {
                let Some(option) = line
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| input.options.get(i))
                else {
                    return InteractionResponse::unanswered(InputStatus::Cancelled);
                };
                Value::String(option.clone())
            }
        }
    };
    InteractionResponse::UserInput {
        status: InputStatus::Answered,
        value,
        source: None,
    }
}

#[cfg(unix)]
async fn read_line(prompt: &str, secret: bool) -> io::Result<Option<String>> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr};

    struct RestoreEcho(Termios);
    impl Drop for RestoreEcho {
        fn drop(&mut self) {
            let _ = tcsetattr(io::stdin(), OptionalActions::Flush, &self.0);
            let _ = writeln!(io::stderr());
        }
    }

    let stdin = io::stdin();
    let _restore = if secret {
        let original = tcgetattr(&stdin)?;
        let mut hidden = original.clone();
        hidden.local_modes.remove(LocalModes::ECHO);
        tcsetattr(&stdin, OptionalActions::Now, &hidden)?;
        Some(RestoreEcho(original))
    } else {
        None
    };
    write!(io::stderr(), "{prompt}")?;
    io::stderr().flush()?;
    // Canonical mode reports readability only for a complete line or EOF.
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    while poll(&mut fds, Some(&Timespec::default()))? == 0 {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let mut line = String::new();
    if stdin.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim_end_matches(['\r', '\n']).to_owned()))
}

#[cfg(not(unix))]
async fn read_line(prompt: &str, secret: bool) -> io::Result<Option<String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    write!(io::stderr(), "{prompt}")?;
    io::stderr().flush()?;
    std::thread::Builder::new().spawn(move || {
        let term = console::Term::stderr();
        let answer = if secret {
            term.read_secure_line()
        } else {
            term.read_line()
        };
        let _ = tx.send(answer);
    })?;
    rx.await.map_err(io::Error::other)?.map(Some)
}
