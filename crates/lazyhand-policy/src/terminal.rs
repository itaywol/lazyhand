use std::io::{self, IsTerminal, Write};
use std::time::Duration;

use serde_json::Value;
use tokio::time::timeout;

use crate::approval::parse_approval_choice;
use crate::{
    ApprovalDecision, ApprovalOutcome, InputKind, InputSpec, InputStatus, InteractionPayload,
    InteractionResponse,
};

pub(crate) async fn request(
    payload: InteractionPayload,
    deadline: Duration,
) -> InteractionResponse {
    match payload {
        InteractionPayload::Approval { request, .. } => {
            if !io::stdin().is_terminal() {
                return ApprovalDecision::once(ApprovalOutcome::Denied).into();
            }
            let summary = match &request.action {
                Some(a) => format!("{} ({})", a.kind(), a.target_summary()),
                None => format!("{:?}", request.kind),
            };
            let prompt = format!(
                "[lazyhand approval] Allow {summary}?\n  Reason: {}\n  [y]es once / [a]lways (this run) / [n]o: ",
                request.reason
            );
            let decision = match timeout(deadline, read_line(&prompt, false)).await {
                Err(_) => ApprovalDecision::once(ApprovalOutcome::Timeout),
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
                InputKind::Choice => format!(" [{}]", input.options.join(" / ")),
            };
            let hint = match &input.default {
                Some(value) if !input.secret => format!(" (default: {value})"),
                _ => String::new(),
            };
            let prompt = format!("[lazyhand input] {prompt}{suffix}{hint}: ");
            match timeout(deadline, read_line(&prompt, input.secret)).await {
                Err(_) => InteractionResponse::unanswered(InputStatus::Timeout),
                Ok(Err(_)) => InteractionResponse::unanswered(InputStatus::Unavailable),
                Ok(Ok(None)) => InteractionResponse::unanswered(InputStatus::Cancelled),
                Ok(Ok(Some(line))) => parse_answer(&input, line),
            }
        }
    }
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
