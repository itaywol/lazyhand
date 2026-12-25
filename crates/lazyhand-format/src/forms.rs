use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormFieldKind {
    Text,
    Choice,
    Bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormField {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: FormFieldKind,
    pub default: Option<&'static str>,
    pub choices: &'static [&'static str],
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFormSpec {
    pub fields: &'static [FormField],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFormSpec {
    pub fields: &'static [FormField],
}

const CONFIG_FIELDS: &[FormField] = &[
    FormField {
        id: "defaults.provider",
        label: "Default provider alias",
        kind: FormFieldKind::Text,
        default: Some("ollama"),
        choices: &[],
        required: true,
    },
    FormField {
        id: "approvals.channel",
        label: "Approval channel",
        kind: FormFieldKind::Choice,
        default: Some("terminal"),
        choices: &["terminal", "deny"],
        required: true,
    },
    FormField {
        id: "workspace.default",
        label: "Default workflow",
        kind: FormFieldKind::Text,
        default: None,
        choices: &[],
        required: false,
    },
];

const MANIFEST_FIELDS: &[FormField] = &[
    FormField {
        id: "name",
        label: "Workflow name",
        kind: FormFieldKind::Text,
        default: None,
        choices: &[],
        required: true,
    },
    FormField {
        id: "description",
        label: "Description",
        kind: FormFieldKind::Text,
        default: None,
        choices: &[],
        required: false,
    },
    FormField {
        id: "template",
        label: "Template",
        kind: FormFieldKind::Choice,
        default: Some("self-evolving-workflow"),
        choices: &[
            "self-evolving-workflow",
            "agent",
            "judge",
            "router",
            "pipeline",
            "bare",
        ],
        required: true,
    },
];

pub fn config_form_spec() -> ConfigFormSpec {
    ConfigFormSpec {
        fields: CONFIG_FIELDS,
    }
}

pub fn manifest_form_spec() -> ManifestFormSpec {
    ManifestFormSpec {
        fields: MANIFEST_FIELDS,
    }
}

pub fn validate_form_value(field: &FormField, value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if field.required && trimmed.is_empty() {
        return Err(format!("{} is required", field.label));
    }
    if field.kind == FormFieldKind::Choice
        && !trimmed.is_empty()
        && !field.choices.contains(&trimmed)
    {
        return Err(format!(
            "{} must be one of {}",
            field.label,
            field.choices.join(", ")
        ));
    }
    if field.kind == FormFieldKind::Bool
        && !trimmed.is_empty()
        && !matches!(trimmed, "true" | "false" | "yes" | "no")
    {
        return Err(format!("{} must be true or false", field.label));
    }
    Ok(())
}
