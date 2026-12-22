use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use camino::Utf8Path;
use clap::{Args, Subcommand, ValueEnum};
use indexmap::IndexMap;
use lazyhand_format::{
    GrantPersistMode, GrantPersistRequest, GrantSpec, proposed_grants_from_jsonl,
};
use lazyhand_policy::RecordedGrant;

use crate::commands::resolve_workflow_dir;

#[derive(Args)]
pub(crate) struct GrantsArgs {
    #[command(subcommand)]
    pub(crate) command: GrantsCommand,
}

#[derive(Subcommand)]
pub(crate) enum GrantsCommand {
    /// Write `grant.proposed` events into overrides/ or manifest.yaml.
    Apply(ApplyArgs),
}

#[derive(Args)]
pub(crate) struct ApplyArgs {
    /// Workflow directory that receives the grants (defaults to the current directory if it is a workflow).
    pub(crate) dir: Option<PathBuf>,

    /// NDJSON graph log containing `grant.proposed` events.
    #[arg(long)]
    pub(crate) from_events: PathBuf,

    /// Write the next overrides file, or append manifest.yaml.
    #[arg(long, value_enum, default_value_t = ApplyMode::Overrides)]
    pub(crate) mode: ApplyMode,

    /// Print the grants and target path without writing.
    #[arg(long)]
    pub(crate) dry_run: bool,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub(crate) enum ApplyMode {
    #[default]
    Overrides,
    Manifest,
}

impl ApplyMode {
    fn persist(self) -> GrantPersistMode {
        match self {
            ApplyMode::Overrides => GrantPersistMode::Overrides,
            ApplyMode::Manifest => GrantPersistMode::Manifest,
        }
    }
}

pub(crate) fn execute(args: GrantsArgs) -> Result<std::process::ExitCode> {
    match args.command {
        GrantsCommand::Apply(args) => apply(args),
    }
}

fn apply(args: ApplyArgs) -> Result<std::process::ExitCode> {
    let base_dir = resolve_workflow_dir(args.dir)?;
    let text = std::fs::read_to_string(&args.from_events)
        .with_context(|| format!("read {}", args.from_events.display()))?;
    let proposed = proposed_grants_from_jsonl(&text)?;
    if proposed.is_empty() {
        println!("no grant.proposed events in {}", args.from_events.display());
        return Ok(std::process::ExitCode::SUCCESS);
    }
    let mut grouped: IndexMap<String, Vec<(GrantSpec, String, String)>> = IndexMap::new();
    for item in proposed {
        grouped
            .entry(item.workflow_dir)
            .or_default()
            .push((item.grant, item.reason, item.run_id));
    }
    for (dir, items) in grouped {
        let root = workflow_root(&base_dir, &dir);
        let mut grants = Vec::new();
        let mut reasons = Vec::new();
        let mut run_id = None;
        for (grant, reason, run) in items {
            if !grants.contains(&grant) {
                grants.push(grant);
            }
            if !reason.is_empty() && !reasons.contains(&reason) {
                reasons.push(reason);
            }
            if run_id.is_none() && !run.is_empty() {
                run_id = Some(run);
            }
        }
        let request = GrantPersistRequest {
            root,
            mode: args.mode.persist(),
            grants,
            source_run_id: run_id,
            reason: (!reasons.is_empty()).then(|| reasons.join("; ")),
        };
        let path = if args.dry_run {
            lazyhand_format::persist_grants_destination(&request)?
        } else {
            lazyhand_format::persist_grants(&request)?
        };
        let shown = path
            .strip_prefix(Utf8Path::from_path(&base_dir).unwrap_or(Utf8Path::new(".")))
            .unwrap_or(&path);
        let mode = match args.mode {
            ApplyMode::Overrides => "overrides",
            ApplyMode::Manifest => "manifest",
        };
        if args.dry_run {
            println!("would persist grants to {shown} ({mode})");
            for grant in &request.grants {
                println!("  {}", lazyhand_format::format_grant(grant));
            }
        } else {
            println!("persisted grants to {shown} ({mode})");
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn workflow_root(top: &Path, workflow_dir: &str) -> PathBuf {
    if workflow_dir.is_empty() || workflow_dir == "." {
        top.to_path_buf()
    } else {
        top.join(workflow_dir)
    }
}

/// Ask the user how to keep grants recorded in this run. Empty input keeps them ephemeral.
pub(crate) fn choose_persisted(grants: &[RecordedGrant]) -> Vec<GrantPersistRequest> {
    if grants.is_empty() || !std::io::stdin().is_terminal() {
        return Vec::new();
    }
    let mut err = std::io::stderr();
    let _ = writeln!(
        err,
        "\n{} grant(s) from this run can be saved:",
        grants.len()
    );
    for (idx, grant) in grants.iter().enumerate() {
        let _ = writeln!(
            err,
            "  [{}] {} {} ({}) {}",
            idx + 1,
            grant.workflow,
            summarize_grant(grant),
            grant_source(grant),
            grant.reason
        );
    }
    let _ = write!(
        err,
        "Save them? [k]eep ephemeral / [o]verrides / [m]anifest.yaml / [i]ndividual: "
    );
    let _ = err.flush();
    match read_choice() {
        PersistChoice::Keep => Vec::new(),
        PersistChoice::Overrides => batches(grants, GrantPersistMode::Overrides),
        PersistChoice::Manifest => batches(grants, GrantPersistMode::Manifest),
        PersistChoice::Individual => individual(grants),
    }
}

enum PersistChoice {
    Keep,
    Overrides,
    Manifest,
    Individual,
}

fn read_choice() -> PersistChoice {
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return PersistChoice::Keep;
    }
    parse_batch_choice(&line).unwrap_or(PersistChoice::Keep)
}

fn parse_batch_choice(line: &str) -> Option<PersistChoice> {
    match line.trim().to_ascii_lowercase().as_str() {
        "" | "k" | "keep" | "n" | "no" => Some(PersistChoice::Keep),
        "o" | "override" | "overrides" => Some(PersistChoice::Overrides),
        "m" | "manifest" => Some(PersistChoice::Manifest),
        "i" | "individual" => Some(PersistChoice::Individual),
        _ => None,
    }
}

fn individual(grants: &[RecordedGrant]) -> Vec<GrantPersistRequest> {
    let mut err = std::io::stderr();
    let mut overrides = Vec::new();
    let mut manifest = Vec::new();
    for grant in grants {
        let _ = write!(
            err,
            "  {} {} — [k]eep / [o]verrides / [m]anifest: ",
            grant.workflow,
            summarize_grant(grant)
        );
        let _ = err.flush();
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_err() {
            continue;
        }
        match parse_batch_choice(&line) {
            Some(PersistChoice::Overrides) => overrides.push(grant.clone()),
            Some(PersistChoice::Manifest) => manifest.push(grant.clone()),
            _ => {}
        }
    }
    let mut out = batches(&overrides, GrantPersistMode::Overrides);
    out.extend(batches(&manifest, GrantPersistMode::Manifest));
    out
}

fn batches(grants: &[RecordedGrant], mode: GrantPersistMode) -> Vec<GrantPersistRequest> {
    let mut grouped: IndexMap<PathBuf, Vec<RecordedGrant>> = IndexMap::new();
    for grant in grants {
        let root = if grant.workflow_root.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            grant.workflow_root.clone()
        };
        grouped.entry(root).or_default().push(grant.clone());
    }
    grouped
        .into_iter()
        .map(|(root, group)| {
            let mut specs = Vec::new();
            let mut reasons = Vec::new();
            let mut run_id = None;
            for grant in group {
                if !specs.contains(&grant.grant) {
                    specs.push(grant.grant);
                }
                if !grant.reason.is_empty() && !reasons.contains(&grant.reason) {
                    reasons.push(grant.reason);
                }
                if run_id.is_none() && !grant.run_id.is_empty() {
                    run_id = Some(grant.run_id);
                }
            }
            GrantPersistRequest {
                root,
                mode,
                grants: specs,
                source_run_id: run_id,
                reason: (!reasons.is_empty()).then(|| reasons.join("; ")),
            }
        })
        .collect()
}

fn summarize_grant(grant: &RecordedGrant) -> String {
    format!("{} {:?}", grant.grant.action, grant.grant.when)
}

fn grant_source(grant: &RecordedGrant) -> &'static str {
    match grant.source {
        lazyhand_policy::GrantRecordSource::Approval => "approval",
        lazyhand_policy::GrantRecordSource::Proposal => "proposal",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_choice_parses_keep_overrides_manifest_and_individual() {
        assert!(matches!(parse_batch_choice("k"), Some(PersistChoice::Keep)));
        assert!(matches!(
            parse_batch_choice(" overrides "),
            Some(PersistChoice::Overrides)
        ));
        assert!(matches!(
            parse_batch_choice("m"),
            Some(PersistChoice::Manifest)
        ));
        assert!(matches!(
            parse_batch_choice("i"),
            Some(PersistChoice::Individual)
        ));
        assert!(parse_batch_choice("later").is_none());
    }
}
