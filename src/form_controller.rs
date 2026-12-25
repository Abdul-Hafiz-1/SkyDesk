//! Persistent Checkpointed Form-Filling Controller.
//!
//! Fixes the exact failure where an agent fills the first field ("Name") and loops
//! announcing "I'm filling the name now" without progressing to remaining fields.
//!
//! Guarantees:
//! - Maintains an explicit field checklist persisted to `%LOCALAPPDATA%\SkyDesk\active_form.json`.
//! - Tracks every field state: `Pending`, `FilledUnverified`, `Verified`, `MissingValue`, `Failed`, `Skipped`.
//! - `next_pending()` ALWAYS advances to the next unfinished field — never repeats a `Verified` field!
//! - Never invents missing required values; marks them `MissingValue` and continues independent fields!
//! - Does NOT submit until all required fields are handled AND submission is authorized!

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    Email,
    Phone,
    Date,
    Textarea,
    Dropdown,
    Autocomplete,
    Checkbox,
    Radio,
    FileUpload,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldStatus {
    Pending,
    FilledUnverified,
    Verified,
    MissingValue,
    Failed,
    Skipped,
}

impl FieldStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Verified | Self::MissingValue | Self::Skipped)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormFieldCheckpoint {
    pub id: String,
    pub label: String,
    pub selector_or_target: String,
    pub kind: FieldKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub selected_method: String,
    #[serde(default)]
    pub planned_value: Option<String>,
    #[serde(default)]
    pub observed_value: Option<String>,
    pub status: FieldStatus,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub fallback_attempts: u32,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActiveFormState {
    pub form_id: String,
    pub page_marker: String,
    pub submit_authorized: bool,
    pub submitted: bool,
    pub fields: Vec<FormFieldCheckpoint>,
}

impl ActiveFormState {
    pub fn new(form_id: impl Into<String>, page_marker: impl Into<String>, submit_authorized: bool, mut fields: Vec<FormFieldCheckpoint>) -> Self {
        for f in &mut fields {
            if f.planned_value.as_deref().map(str::trim).unwrap_or("").is_empty() && f.required {
                f.status = FieldStatus::MissingValue;
            }
        }
        Self {
            form_id: form_id.into(),
            page_marker: page_marker.into(),
            submit_authorized,
            submitted: false,
            fields,
        }
    }

    /// Always returns the next unfinished field (NEVER returns an already-`Verified` field!).
    pub fn next_pending(&self) -> Option<&FormFieldCheckpoint> {
        self.fields
            .iter()
            .find(|f| matches!(f.status, FieldStatus::Pending | FieldStatus::FilledUnverified | FieldStatus::Failed) && f.attempts < 2 && f.planned_value.is_some())
    }

    pub fn record_outcome(&mut self, field_id: &str, observed: Option<String>, verified: bool, error: Option<String>) -> bool {
        let Some(f) = self.fields.iter_mut().find(|x| x.id == field_id) else {
            return false;
        };
        f.attempts += 1;
        f.observed_value = observed;
        f.last_error = error;
        if verified {
            f.status = FieldStatus::Verified;
            f.last_error = None;
        } else if f.attempts >= 2 {
            f.status = FieldStatus::Failed;
        } else {
            f.status = FieldStatus::FilledUnverified;
        }
        true
    }

    pub fn missing_required(&self) -> Vec<String> {
        self.fields
            .iter()
            .filter(|f| f.required && f.status == FieldStatus::MissingValue)
            .map(|f| f.label.clone())
            .collect()
    }

    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let total = self.fields.len();
        let verified = self.fields.iter().filter(|f| f.status == FieldStatus::Verified).count();
        let missing = self.fields.iter().filter(|f| f.status == FieldStatus::MissingValue).count();
        let failed = self.fields.iter().filter(|f| f.status == FieldStatus::Failed).count();
        (total, verified, missing, failed)
    }

    pub fn ready_to_submit(&self) -> bool {
        if !self.submit_authorized || self.submitted {
            return false;
        }
        self.fields
            .iter()
            .filter(|f| f.required)
            .all(|f| f.status == FieldStatus::Verified)
    }

    pub fn summary(&self) -> String {
        let (total, verified, missing, failed) = self.counts();
        let next = self.next_pending().map(|f| f.label.as_str()).unwrap_or("none");
        let missing_list = self.missing_required();
        if missing_list.is_empty() {
            format!("{verified}/{total} verified, {failed} failed, next={next}")
        } else {
            format!("{verified}/{total} verified, {missing} missing ({}), {failed} failed, next={next}", missing_list.join(", "))
        }
    }
}

pub struct FormController {
    path: PathBuf,
    persist: bool,
    current: Option<ActiveFormState>,
}

impl FormController {
    pub fn load_default() -> Self {
        let path = crate::settings::data_dir().join("active_form.json");
        let current = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<ActiveFormState>(&s).ok());
        Self { path, persist: true, current }
    }

    pub fn in_memory() -> Self {
        Self { path: PathBuf::new(), persist: false, current: None }
    }

    fn save(&self) {
        if !self.persist {
            return;
        }
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Some(cur) = &self.current {
            if let Ok(txt) = serde_json::to_string_pretty(cur) {
                let _ = fs::write(&self.path, txt);
            }
        } else {
            let _ = fs::remove_file(&self.path);
        }
    }

    pub fn begin(&mut self, state: ActiveFormState) {
        self.current = Some(state);
        self.save();
    }

    pub fn active(&self) -> Option<&ActiveFormState> {
        self.current.as_ref()
    }

    pub fn active_mut(&mut self) -> Option<&mut ActiveFormState> {
        self.current.as_mut()
    }

    pub fn clear(&mut self) {
        self.current = None;
        self.save();
    }

    pub fn persist_now(&self) {
        self.save();
    }
}

static GLOBAL_FORM: OnceLock<Mutex<FormController>> = OnceLock::new();

pub fn global() -> &'static Mutex<FormController> {
    GLOBAL_FORM.get_or_init(|| Mutex::new(FormController::load_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_field(id: &str, label: &str, kind: FieldKind, req: bool, val: Option<&str>) -> FormFieldCheckpoint {
        FormFieldCheckpoint {
            id: id.into(),
            label: label.into(),
            selector_or_target: format!("#{id}"),
            kind,
            required: req,
            disabled: false,
            read_only: false,
            selected_method: String::new(),
            planned_value: val.map(String::from),
            observed_value: None,
            status: FieldStatus::Pending,
            attempts: 0,
            fallback_attempts: 0,
            last_error: None,
        }
    }

    #[test]
    fn progresses_through_all_eight_fields_never_repeats_verified_and_handles_missing() {
        let fields = vec![
            mk_field("name", "Full Name", FieldKind::Text, true, Some("Asha Rao")),
            mk_field("email", "Email", FieldKind::Email, true, Some("asha@example.com")),
            mk_field("phone", "Phone", FieldKind::Phone, true, Some("+91 90000 11111")),
            mk_field("dob", "Date of Birth", FieldKind::Date, false, Some("1995-04-12")),
            mk_field("country", "Country", FieldKind::Dropdown, true, Some("India")),
            mk_field("address", "Address", FieldKind::Textarea, true, None), // missing required!
            mk_field("terms", "Accept Terms", FieldKind::Checkbox, true, Some("true")),
            mk_field("resume", "Resume", FieldKind::FileUpload, false, Some("resume.pdf")),
        ];
        let mut form = ActiveFormState::new("reg_1", "page_1", true, fields);

        // Missing required field is flagged immediately without inventing a value
        assert_eq!(form.missing_required(), vec!["Address"]);
        assert!(!form.ready_to_submit());

        // Advance through every single available field strictly once
        let mut order = Vec::new();
        while let Some(next) = form.next_pending() {
            let id = next.id.clone();
            let val = next.planned_value.clone();
            order.push(id.clone());
            assert!(form.record_outcome(&id, val, true, None));
        }
        assert_eq!(order, vec!["name", "email", "phone", "dob", "country", "terms", "resume"]);
        let (total, verified, missing, failed) = form.counts();
        assert_eq!((total, verified, missing, failed), (8, 7, 1, 0));
        // Cannot submit while required Address is still missing!
        assert!(!form.ready_to_submit());
    }
}
