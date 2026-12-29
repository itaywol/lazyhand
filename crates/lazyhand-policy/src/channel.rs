use std::path::{Path, PathBuf};
use std::sync::Arc;

use lazyhand_format::{ApprovalChannelSetting, ApprovalChannelType};

use crate::approval::{AutoChannel, ScriptedChannel, TerminalChannel, UnavailableTerminalChannel};
use crate::interaction::InteractionChannel as ApprovalChannel;

pub const NON_TTY_TERMINAL_NOTE: &str =
    "approvals.channel is \"terminal\" but stdin/stdout is not a TTY; denying approvals";
pub const TELEGRAM_HEADLESS_NOTE: &str =
    "terminal is not attached; approval requests go to Telegram";

/// How a surface treats `[approvals].channel = "terminal"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalLeg {
    /// Prompt on the local TTY.
    Interactive,
    /// Headless CLI without Telegram: deny.
    HeadlessDeny,
    /// Headless CLI with Telegram: keep a terminal leg so the companion can answer.
    HeadlessTelegram,
    /// Daemon: leave the surface hub in effect.
    Surface,
}

#[derive(Clone)]
pub struct ResolvedApprovalChannel {
    /// `None` leaves the manifest or surface channels in effect.
    pub channel: Option<Arc<dyn ApprovalChannel>>,
    pub note: Option<&'static str>,
}

/// `--approve` wins over `[approvals].channel`. When neither is set, manifest channels apply.
pub fn resolve_approval_channel(
    cli: Option<&str>,
    configured: Option<&ApprovalChannelSetting>,
    terminal: TerminalLeg,
    script_base: &Path,
) -> Result<ResolvedApprovalChannel, String> {
    if let Some(mode) = cli {
        return Ok(ResolvedApprovalChannel {
            channel: Some(parse_approval_channel(mode)?),
            note: None,
        });
    }
    match configured {
        Some(ApprovalChannelSetting::Terminal) => Ok(resolve_terminal(terminal)),
        Some(ApprovalChannelSetting::Deny) => Ok(ResolvedApprovalChannel {
            channel: Some(Arc::new(AutoChannel::deny())),
            note: None,
        }),
        Some(ApprovalChannelSetting::Script(path)) => {
            let script = config_script_path(script_base, path);
            let channel = ScriptedChannel::from_file(&script)?;
            Ok(ResolvedApprovalChannel {
                channel: Some(Arc::new(channel)),
                note: None,
            })
        }
        None => Ok(ResolvedApprovalChannel {
            channel: None,
            note: None,
        }),
    }
}

fn resolve_terminal(terminal: TerminalLeg) -> ResolvedApprovalChannel {
    match terminal {
        TerminalLeg::Interactive => ResolvedApprovalChannel {
            channel: Some(Arc::new(TerminalChannel::default())),
            note: None,
        },
        TerminalLeg::HeadlessTelegram => ResolvedApprovalChannel {
            channel: Some(Arc::new(UnavailableTerminalChannel::new("terminal"))),
            note: Some(TELEGRAM_HEADLESS_NOTE),
        },
        TerminalLeg::HeadlessDeny => ResolvedApprovalChannel {
            channel: Some(Arc::new(AutoChannel::deny())),
            note: Some(NON_TTY_TERMINAL_NOTE),
        },
        TerminalLeg::Surface => ResolvedApprovalChannel {
            channel: None,
            note: None,
        },
    }
}

fn cli_channel_type(spec: &str) -> ApprovalChannelType {
    match spec.trim() {
        "deny" => ApprovalChannelType::Deny,
        "allow" => ApprovalChannelType::Allow,
        "terminal" => ApprovalChannelType::Terminal,
        _ => ApprovalChannelType::Scripted,
    }
}

pub fn approval_override_type(
    cli: Option<&str>,
    configured: Option<&ApprovalChannelSetting>,
) -> Option<ApprovalChannelType> {
    cli.map(cli_channel_type).or_else(|| {
        configured.map(|setting| match setting {
            ApprovalChannelSetting::Terminal => ApprovalChannelType::Terminal,
            ApprovalChannelSetting::Deny => ApprovalChannelType::Deny,
            ApprovalChannelSetting::Script(_) => ApprovalChannelType::Scripted,
        })
    })
}

pub fn parse_approval_channel(spec: &str) -> Result<Arc<dyn ApprovalChannel>, String> {
    match cli_channel_type(spec) {
        ApprovalChannelType::Deny => Ok(Arc::new(AutoChannel::deny())),
        ApprovalChannelType::Allow => Ok(Arc::new(AutoChannel::allow())),
        ApprovalChannelType::Terminal => Ok(Arc::new(TerminalChannel::default())),
        ApprovalChannelType::Scripted => Ok(Arc::new(ScriptedChannel::from_file(Path::new(
            spec.trim(),
        ))?)),
    }
}

pub fn config_script_path(base: &Path, script: &str) -> PathBuf {
    let path = Path::new(script);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}
