use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use lazyhand_policy::{ApprovalScope, InputKind, InteractionPayload, PersistTarget};

use super::{App, editor::Edit, layout::Focus, modals::Menu, session::Live};

mod plan;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Interrupt,
    Quit,
    Back,
    Accept,
    Previous,
    Next,
    Edit(Edit),
    Approve(ApprovalScope, Option<PersistTarget>),
    Deny,
    Answer(bool),
    Commands,
    Run,
    FocusNext,
    FocusPrevious,
    Zoom,
    Resize(i16),
    Sidebar,
    Mouse,
    Graph,
    Canvas,
    InspectNode,
    Pan(i16, i16),
    Scale(bool),
    Fold,
    Follow,
    GraphLine(i16),
    Line(i16),
    Page(i16),
    Switch(bool),
    Collapse(bool),
    Workspaces,
    Reload,
    Inspector,
    Details,
    History,
    EditFile,
    Target,
    Review,
    Promote,
    Discard,
    Check,
    Test,
    New,
    Doctor,
    AddWorkspace,
    RemoveWorkspace,
    Evolve,
    ApplyHint,
    Comment,
    RemoveComment,
    NextComment,
    SendComments,
    PlanBoundary(bool),
    Cycle(bool),
    FoldAll,
    DebugRun,
    Configure,
}

#[derive(Clone, Copy)]
pub(super) struct Binding {
    key: KeyCode,
    modifiers: KeyModifiers,
    pub action: Action,
    pub label: &'static str,
}

impl Binding {
    pub fn shortcut(self) -> String {
        use KeyCode::*;
        let key = match self.key {
            Char('?') if self.action == Action::Commands => "Ctrl+P/?".into(),
            Char(' ') => "Space".into(),
            Char(c) if self.modifiers.contains(KeyModifiers::CONTROL) => {
                c.to_ascii_uppercase().to_string()
            }
            Char(c) => c.to_string(),
            Up => "↑".into(),
            Down => "↓".into(),
            Left => "←".into(),
            Right => "→".into(),
            BackTab => "Shift+Tab".into(),
            PageDown => "PgDn".into(),
            PageUp => "PgUp".into(),
            key => format!("{key:?}"),
        };
        if self.modifiers.contains(KeyModifiers::CONTROL) {
            format!("Ctrl+{key}")
        } else {
            key
        }
    }

    fn matches(self, key: KeyEvent) -> bool {
        let code_matches = self.key == key.code
            || matches!(
                (self.key, key.code),
                (KeyCode::Char(bound), KeyCode::Char(got))
                    if bound.is_ascii_uppercase()
                        && got == bound.to_ascii_lowercase()
                        && key.modifiers == KeyModifiers::SHIFT
            );
        if !code_matches {
            return false;
        }
        self.modifiers == key.modifiers
            || (self.modifiers.is_empty()
                && (key.modifiers.is_empty()
                    || (key.modifiers == KeyModifiers::SHIFT
                        && !matches!(self.key, KeyCode::Char(c) if c.is_ascii_lowercase()))))
    }
}

fn bind(key: KeyCode, action: Action, label: &'static str) -> Binding {
    Binding {
        key,
        modifiers: KeyModifiers::NONE,
        action,
        label,
    }
}

fn bind_ctrl(key: KeyCode, action: Action, label: &'static str) -> Binding {
    Binding {
        key,
        modifiers: KeyModifiers::CONTROL,
        action,
        label,
    }
}

fn text_submit(label: &'static str) -> [Binding; 4] {
    [
        bind(KeyCode::Enter, Action::Edit(Edit::Type('\n')), "newline"),
        bind_ctrl(KeyCode::Char('s'), Action::Accept, label),
        bind_ctrl(KeyCode::Enter, Action::Accept, label),
        Binding {
            key: KeyCode::Enter,
            modifiers: KeyModifiers::ALT,
            action: Action::Accept,
            label,
        },
    ]
}

pub(super) fn bindings(app: &App) -> Vec<Binding> {
    let mut keys = context_keys(app);
    apply_key_overrides(app, &mut keys);
    keys
}

fn page_keys() -> [Binding; 2] {
    [
        bind(KeyCode::PageUp, Action::Page(-1), "page up"),
        bind(KeyCode::PageDown, Action::Page(1), "page down"),
    ]
}

fn context_keys(app: &App) -> Vec<Binding> {
    use Action::*;
    use KeyCode::{BackTab, Char, Down, Enter, Esc, Left, Right, Tab, Up};
    let back = bind(Esc, Back, "back");
    let arrows = [bind(Up, Previous, "previous"), bind(Down, Next, "next")];
    let pages = page_keys();
    if app.loading.is_some() {
        return vec![];
    }
    if let Some(prompt) = app.prompt() {
        if let Some(review) = &prompt.plan {
            return plan::bindings(review);
        }
        let mut keys = prompt_bindings(prompt.payload(), app.personal_persist_offered());
        keys.push(bind(Esc, Back, prompt.escape_label()));
        keys.extend(pages);
        return keys;
    }
    if matches!(app.overlay, Some(super::app::Overlay::Node(_))) {
        return vec![back, pages[0], pages[1]];
    }
    if let Some(form) = app.form() {
        let mut keys = vec![
            bind(Enter, Accept, if form.last() { "submit" } else { "next" }),
            bind(Tab, Next, "next field"),
            back,
            bind(BackTab, Previous, "previous field"),
        ];
        if form.choice_focused() {
            keys.extend([
                bind(Left, Cycle(false), "previous option"),
                bind(Right, Cycle(true), "next option"),
                bind(Up, Cycle(false), "previous option"),
                bind(Down, Cycle(true), "next option"),
            ]);
        } else {
            keys.extend(arrows);
        }
        keys.extend(pages);
        return keys;
    }
    if let Some(picker) = app.picker() {
        if let Menu::Confirm { promote } = &picker.menu {
            return vec![
                bind(
                    Char('y'),
                    Accept,
                    if *promote { "promote" } else { "delete" },
                ),
                bind(Char('n'), Back, "keep draft"),
                back,
            ];
        }
        let mut keys = arrows.to_vec();
        keys.extend([bind(Enter, Accept, "choose"), back]);
        if matches!(picker.menu, Menu::ResumeSteps { .. }) {
            keys.push(bind(Char('e'), EditFile, "edit resume JSON"));
        }
        return keys;
    }
    if app.inputs.editing() {
        let mut keys = text_submit(if app.inputs.last() { "run" } else { "next" }).to_vec();
        if app.inputs.on_run_in() {
            keys[0] = bind(Enter, Accept, "run");
        }
        keys.extend([
            bind(Tab, Next, "next field"),
            back,
            bind(BackTab, Previous, "previous field"),
            arrows[0],
            arrows[1],
        ]);
        keys.extend(pages);
        return keys;
    }
    if let Some(doc) = app.doc() {
        let mut keys = vec![back];
        if doc.review().is_some() || doc.output_title() == Some("Draft review") {
            keys.extend([
                bind(Char('a'), Promote, "approve"),
                bind(Char('e'), EditFile, "edit draft"),
                bind(Char('n'), Discard, "discard"),
            ]);
        } else {
            keys.extend([
                bind(Tab, Next, "next tab"),
                bind(BackTab, Previous, "previous tab"),
                bind(Right, Next, "next tab"),
                bind(Left, Previous, "previous tab"),
            ]);
        }
        keys.extend([
            bind(Up, Line(-1), "up"),
            bind(Down, Line(1), "down"),
            bind(Char('q'), Back, "close"),
        ]);
        keys.extend(pages);
        return keys;
    }
    navigation(app, app.view.active_focus(app.live.is_some()))
}

pub(super) fn hints(app: &App) -> Vec<Binding> {
    use Action::*;
    let mut keys = bindings(app);
    if app.prompt().is_some_and(|p| p.plan.is_some()) {
        return plan::hints(keys);
    }
    if app.form().is_some() {
        let wanted = [Accept, Next, Back, Cycle(false), Cycle(true), Previous];
        return ordered(&keys, &wanted);
    }
    if app.prompt().is_some() || app.picker().is_some() || app.inputs.editing() {
        return keys;
    }
    if app.live.as_ref().is_some_and(Live::launching) {
        keys.retain(|binding| binding.action != FocusNext);
    }
    if matches!(app.overlay, Some(super::app::Overlay::Node(_))) {
        return keys;
    }
    if app.doc().is_some() {
        keys.truncate(3);
        return keys;
    }
    let wanted =
        if app.view.active_focus(app.live.is_some()) == Focus::Activity && app.activity.has_run() {
            &[Fold, Details, Back, FocusNext, Commands][..]
        } else if app.view.focus == Focus::Activity && !app.activity.has_run() {
            &[Accept, Back, FocusNext, Commands][..]
        } else if app.view.focus == Focus::Browse && app.live.is_none() && !app.view.replay {
            &[
                Run, Review, Evolve, Details, FocusNext, Commands, Workspaces,
            ][..]
        } else {
            &[Back, InspectNode, Details, FocusNext, Commands][..]
        };
    ordered(&keys, wanted)
}

pub(super) fn overview_actions(app: &App) -> Vec<Binding> {
    use Action::*;
    let mut keys = navigation(app, Focus::Browse);
    apply_key_overrides(app, &mut keys);
    let wanted = if app.catalog().items.is_empty() {
        &[Evolve, Workspaces, Commands][..]
    } else {
        &[Run, Review, Evolve, EditFile, Inspector, History][..]
    };
    ordered(&keys, wanted)
}

fn ordered(keys: &[Binding], wanted: &[Action]) -> Vec<Binding> {
    wanted
        .iter()
        .filter_map(|action| keys.iter().find(|key| key.action == *action).copied())
        .collect()
}

fn prompt_bindings(payload: &InteractionPayload, personal: bool) -> Vec<Binding> {
    use Action::*;
    use KeyCode::{Char, Down, Enter, Up};
    let mut keys = Vec::new();
    match payload {
        InteractionPayload::Approval { allow_persist, .. } => {
            keys.push(bind(Char('y'), Approve(ApprovalScope::Once, None), "once"));
            keys.push(bind(
                Char('a'),
                Approve(ApprovalScope::Run, None),
                "this run",
            ));
            if *allow_persist {
                keys.push(bind(
                    Char('o'),
                    Approve(ApprovalScope::Run, Some(PersistTarget::Overrides)),
                    "overrides",
                ));
                keys.push(bind(
                    Char('m'),
                    Approve(ApprovalScope::Run, Some(PersistTarget::Manifest)),
                    "manifest",
                ));
                if personal {
                    keys.push(bind(
                        Char('p'),
                        Approve(ApprovalScope::Run, Some(PersistTarget::Personal)),
                        "remember personally",
                    ));
                }
            }
            keys.push(bind(Char('n'), Deny, "deny"));
        }
        InteractionPayload::PlanReview { .. } => {
            unreachable!("plan bindings depend on review state")
        }
        InteractionPayload::StepDebug { .. } => {
            keys.push(bind(Char('c'), Accept, "continue"));
            keys.push(bind(Char('e'), EditFile, "edit input"));
            keys.push(bind(Char('s'), Deny, "skip"));
            keys.push(bind(Char('a'), Back, "abort"));
        }
        InteractionPayload::UserInput { input, .. } => match input.kind {
            InputKind::Text => keys.extend(text_submit("submit")),
            InputKind::Choice => {
                keys.extend([bind(Up, Previous, "previous"), bind(Down, Next, "next")]);
                keys.push(bind(Enter, Accept, "choose"));
            }
            InputKind::Confirm => {
                keys.push(bind(Char('y'), Answer(true), "yes"));
                keys.push(bind(Char('n'), Answer(false), "no"));
                if input.default.is_some() {
                    keys.push(bind(Enter, Accept, "default"));
                }
            }
        },
    }
    keys
}

fn navigation(app: &App, focus: Focus) -> Vec<Binding> {
    use Action::*;
    use KeyCode::{BackTab, Char, Down, End, Enter, Esc, Left, Right, Tab, Up};
    let mut keys = vec![];
    let live = app.live.is_some();
    let browse = !live && !app.view.replay;
    let canvas = focus == Focus::Graph && app.graph.canvas();
    let on_actions = browse && focus == Focus::Activity && !app.activity.has_run();
    let catalog = app.catalog();
    let draft = catalog.selected().is_ok_and(|item| item.draft);
    if app.view.zoom {
        keys.push(bind(Esc, Back, "restore split"));
    } else if app.view.showing_details() {
        keys.push(bind(Esc, Back, "close details"));
    } else if app.view.replay {
        keys.push(bind(Esc, Back, "leave replay"));
    } else if focus != Focus::Browse && !live {
        keys.push(bind(Esc, Back, "browse"));
    }
    if canvas {
        keys.push(bind(Enter, InspectNode, "inspect node"));
    } else if focus == Focus::Activity && app.activity.has_run() {
        if !app.view.showing_details() {
            keys.push(bind(Enter, Fold, "fold / expand"));
        }
    } else if on_actions {
        keys.push(bind(Enter, Accept, "choose action"));
    } else if browse && focus == Focus::Browse {
        if catalog.items.is_empty() {
            if !catalog.is_remote() && !catalog.unavailable {
                keys.push(bind(Enter, Evolve, "create or evolve"));
            }
        } else if draft {
            keys.push(bind(Enter, Review, "review draft"));
        } else if app.runnable() {
            let label = if app.inputs.has_fields() {
                "prepare run"
            } else {
                "run"
            };
            keys.push(bind(Enter, Run, label));
        }
    }
    if browse && !catalog.is_remote() && !catalog.unavailable && focus != Focus::Graph {
        keys.push(bind(Char('+'), Evolve, "create or evolve"));
    }
    keys.push(bind(Char('?'), Commands, "commands"));
    if draft && browse {
        keys.push(bind(Char('d'), Review, "review draft"));
    }
    if app.activity.has_run() {
        keys.push(bind(
            Char('v'),
            Details,
            if app.view.showing_details() {
                "show summary"
            } else {
                "run details"
            },
        ));
    }
    keys.extend([
        bind(
            Tab,
            FocusNext,
            if browse && focus == Focus::Browse && !app.activity.has_run() {
                "actions"
            } else {
                "focus pane"
            },
        ),
        bind(
            Char('z'),
            Zoom,
            if app.view.zoom {
                "restore split"
            } else {
                "zoom pane"
            },
        ),
        bind(Char('g'), Graph, "steps / detailed"),
    ]);
    if app.graph.fits_canvas() && (!app.view.zoom || focus == Focus::Graph) {
        keys.push(bind(Char('c'), Canvas, "canvas / list"));
    }
    if browse && (app.multiple() || catalog.shows_sidebar()) {
        keys.push(bind(Char('w'), Workspaces, "workspaces"));
    }
    if browse && app.pkg.is_some() {
        keys.push(bind(Char('i'), Inspector, "inspector"));
    }
    if !live && app.runnable() && !catalog.items.is_empty() {
        keys.push(bind(Char('h'), History, "run history"));
    }
    if !live && app.hints.iter().any(|hint| hint.fix.is_some()) {
        keys.push(bind(Char('f'), ApplyHint, "apply hint"));
    }
    keys.extend(page_keys());
    keys.extend([
        bind(End, Follow, "follow activity"),
        bind(Char(' '), Fold, "fold / expand"),
        bind(Char('Z'), FoldAll, "fold all activity"),
        bind(BackTab, FocusPrevious, "previous pane"),
    ]);
    if canvas {
        keys.extend([
            bind(Up, Line(-1), "node above"),
            bind(Down, Line(1), "node below"),
            bind(Left, GraphLine(-1), "node left"),
            bind(Right, GraphLine(1), "node right"),
            bind(Char('+'), Scale(true), "zoom in"),
            bind(Char('-'), Scale(false), "zoom out"),
            bind(Char('H'), Pan(-6, 0), "pan left"),
            bind(Char('L'), Pan(6, 0), "pan right"),
            bind(Char('K'), Pan(0, -3), "pan up"),
            bind(Char('J'), Pan(0, 3), "pan down"),
        ]);
    } else if on_actions {
        keys.extend([
            bind(Up, Cycle(false), "previous action"),
            bind(Down, Cycle(true), "next action"),
            bind(Left, Cycle(false), "previous action"),
            bind(Right, Cycle(true), "next action"),
        ]);
    } else if focus == Focus::Browse && browse && app.browse_count() > 1 {
        keys.extend([
            bind(Up, Switch(false), "previous entry"),
            bind(Down, Switch(true), "next entry"),
        ]);
    } else {
        keys.extend([
            bind(Up, Line(-1), "scroll up"),
            bind(Down, Line(1), "scroll down"),
        ]);
    }
    if focus == Focus::Activity && app.activity.has_run() && !app.view.showing_details() {
        keys.extend([
            bind(Left, Collapse(true), "collapse / parent"),
            bind(Right, Collapse(false), "expand row"),
        ]);
    } else if browse && focus == Focus::Browse && !canvas {
        keys.extend([
            bind(Left, Collapse(true), "collapse workspace"),
            bind(Right, Collapse(false), "expand workspace"),
        ]);
    } else if !canvas && !on_actions && (!app.view.zoom || focus == Focus::Graph) {
        keys.extend([
            bind(Left, GraphLine(-1), "graph up"),
            bind(Right, GraphLine(1), "graph down"),
        ]);
    }
    if (app.multiple() || catalog.workspace.is_some() || catalog.items.is_empty()) && !app.view.zoom
    {
        keys.push(bind(Char('b'), Sidebar, "toggle sidebar"));
    }
    if !app.view.zoom && app.showing_run() {
        keys.extend([
            bind(Char('['), Resize(-5), "grow graph"),
            bind(Char(']'), Resize(5), "grow activity"),
        ]);
    }
    if browse {
        if !app.remote_selected() && !catalog.items.is_empty() {
            keys.push(bind(Char('e'), EditFile, "edit workflow files"));
            if catalog.items.len() > 1 {
                keys.push(bind(Char('x'), Target, "run another workflow"));
            }
        }
        if app.remote_selected() && !catalog.items.is_empty() {
            keys.push(bind(
                Char('r'),
                Run,
                if app.inputs.has_fields() {
                    "edit inputs"
                } else {
                    "run"
                },
            ));
        } else if !app.remote_selected() {
            keys.push(bind(Char('r'), Reload, "reload workspace"));
        }
        if draft {
            keys.push(bind(Char('n'), Discard, "discard draft"));
        }
    }
    keys.push(bind(
        Char('m'),
        Mouse,
        if app.mouse.on {
            "turn mouse off"
        } else {
            "turn mouse on"
        },
    ));
    if !live {
        keys.push(bind(Char('q'), Quit, "quit"));
    }
    if app.view.showing_details() {
        keys.retain(|binding| {
            binding.action != FoldAll && (focus != Focus::Activity || binding.action != Fold)
        });
    }
    if !app.graph.loaded() {
        keys.retain(|binding| {
            !matches!(
                binding.action,
                Graph
                    | GraphLine(_)
                    | Canvas
                    | InspectNode
                    | Scale(_)
                    | Pan(_, _)
                    | Zoom
                    | Resize(_)
            )
        });
    }
    keys
}

fn apply_key_overrides(app: &App, keys: &mut [Binding]) {
    for (action_name, chord) in &app.key_overrides {
        let Some(action) = action_from_name(action_name) else {
            continue;
        };
        let Some((code, modifiers)) = parse_chord(chord) else {
            continue;
        };
        if keys.iter().any(|binding| {
            binding.action != action && binding.key == code && binding.modifiers == modifiers
        }) {
            continue;
        }
        if keys.iter().any(|binding| {
            binding.action != action
                && binding.modifiers == modifiers
                && matches!(
                    (binding.key, code),
                    (KeyCode::Char(left), KeyCode::Char(right)) if left.eq_ignore_ascii_case(&right)
                )
        }) {
            continue;
        }
        if let Some(binding) = keys.iter_mut().find(|binding| binding.action == action) {
            binding.key = code;
            binding.modifiers = modifiers;
        }
    }
}

pub(super) fn valid_override(action: &str, chord: &str) -> bool {
    action_from_name(action).is_some() && parse_chord(chord).is_some()
}

const BUILTIN_CHORDS: &[(&str, &str)] = &[
    ("quit", "q"),
    ("reload", "r"),
    ("history", "h"),
    ("zoom", "z"),
    ("fold_all", "Z"),
    ("edit", "e"),
    ("review", "d"),
    ("promote", "a"),
    ("discard", "n"),
    ("inspector", "i"),
    ("details", "v"),
    ("mouse", "m"),
];

pub(super) fn compile_key_overrides(
    raw: std::collections::BTreeMap<String, String>,
) -> (std::collections::BTreeMap<String, String>, Vec<String>) {
    let mut overrides = std::collections::BTreeMap::new();
    let mut warnings = Vec::new();
    let mut claimed = std::collections::BTreeMap::<String, String>::new();
    for (action, chord) in raw {
        if !valid_override(&action, &chord) {
            warnings.push(format!("Ignoring invalid key override `{action}`"));
            continue;
        }
        if let Some((builtin, _)) = BUILTIN_CHORDS
            .iter()
            .find(|(name, key)| *key == chord && *name != action)
        {
            warnings.push(format!(
                "Ignoring conflicting key override `{action}` on `{chord}` used by `{builtin}`"
            ));
            continue;
        }
        if let Some(other) = claimed.get(&chord) {
            warnings.push(format!(
                "Ignoring conflicting key override `{action}` and `{other}` on `{chord}`"
            ));
            overrides.remove(other);
            claimed.remove(&chord);
            continue;
        }
        claimed.insert(chord.clone(), action.clone());
        overrides.insert(action, chord);
    }
    (overrides, warnings)
}

fn action_from_name(name: &str) -> Option<Action> {
    Some(match name {
        "run" => Action::Run,
        "quit" => Action::Quit,
        "reload" => Action::Reload,
        "history" => Action::History,
        "review" => Action::Review,
        "promote" => Action::Promote,
        "discard" => Action::Discard,
        "commands" => Action::Commands,
        "fold" => Action::Fold,
        "fold_all" => Action::FoldAll,
        "debug" => Action::DebugRun,
        "configure" => Action::Configure,
        _ => return None,
    })
}

fn parse_chord(raw: &str) -> Option<(KeyCode, KeyModifiers)> {
    let mut modifiers = KeyModifiers::NONE;
    let mut key = raw.trim();
    loop {
        let lower = key.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("ctrl+") {
            modifiers |= KeyModifiers::CONTROL;
            key = &key[key.len() - rest.len()..];
        } else if let Some(rest) = lower.strip_prefix("alt+") {
            modifiers |= KeyModifiers::ALT;
            key = &key[key.len() - rest.len()..];
        } else if let Some(rest) = lower.strip_prefix("shift+") {
            modifiers |= KeyModifiers::SHIFT;
            key = &key[key.len() - rest.len()..];
        } else {
            break;
        }
    }
    let code = match key {
        "enter" => KeyCode::Enter,
        "esc" | "escape" => KeyCode::Esc,
        "space" => KeyCode::Char(' '),
        "tab" => KeyCode::Tab,
        value if value.chars().count() == 1 => KeyCode::Char(value.chars().next()?),
        _ => return None,
    };
    Some((code, modifiers))
}

pub(super) fn resolve(app: &App, key: KeyEvent) -> Option<Action> {
    use KeyCode::{Backspace, Char, Delete, End, Home, Left, Right};
    if key.modifiers == KeyModifiers::CONTROL && key.code == Char('c') {
        return Some(Action::Interrupt);
    }
    let keys = bindings(app);
    if key.modifiers == KeyModifiers::CONTROL && key.code == Char('p') {
        return keys
            .iter()
            .any(|b| b.action == Action::Commands)
            .then_some(Action::Commands);
    }
    if let Some(binding) = keys.iter().copied().find(|b| b.matches(key)) {
        return Some(binding.action);
    }
    if !(key.modifiers - KeyModifiers::SHIFT).is_empty() {
        return None;
    }
    let editing = if let Some(prompt) = app.prompt() {
        prompt.accepts_text()
    } else if let Some(form) = app.form() {
        form.accepts_text()
    } else if let Some(picker) = app.picker() {
        matches!(picker.menu, Menu::Commands(_))
    } else {
        app.inputs.editing()
    };
    if !editing {
        return None;
    }
    let edit = match key.code {
        Char(c) if !c.is_control() => Edit::Type(c),
        Left => Edit::Left,
        Right => Edit::Right,
        Home => Edit::Start,
        End => Edit::End,
        Backspace => Edit::Backspace,
        Delete => Edit::Delete,
        _ => return None,
    };
    Some(Action::Edit(edit))
}
