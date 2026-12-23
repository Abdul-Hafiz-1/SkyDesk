//! Structured multi-turn conversation engine with local persistence,
//! bounded context windowing, automatic compaction/summarization, and separation
//! between conversation memory and ephemeral environment observations.

#![allow(dead_code)]

use crate::settings::data_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECENT_TURNS: usize = 20;
const SUMMARIZE_THRESHOLD: usize = 28;
const MAX_CONVERSATIONS: usize = 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
    Error,
    Observation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultRecord {
    pub call_id: String,
    pub name: String,
    pub ok: bool,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: u64,
    pub conversation_id: String,
    pub role: Role,
    pub content: String,
    pub timestamp_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<ToolCallRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_result: Option<ToolResultRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub created_secs: u64,
    pub updated_secs: u64,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub messages: Vec<Message>,
    /// Compact key facts extracted from turns (e.g., last location, last search results).
    #[serde(default)]
    pub pinned_facts: Vec<String>,
    /// Ordered list of items from the most recent search/list so follow-ups like "the second one" resolve cleanly.
    #[serde(default)]
    pub last_result_items: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConversationStore {
    pub active_id: String,
    pub next_msg_id: u64,
    pub conversations: Vec<Conversation>,
}

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn store_path() -> PathBuf {
    data_dir().join("conversations.json")
}

impl Conversation {
    pub fn new(id: String) -> Self {
        let now = epoch_secs();
        Self {
            id,
            title: "New conversation".to_string(),
            created_secs: now,
            updated_secs: now,
            summary: String::new(),
            messages: Vec::new(),
            pinned_facts: Vec::new(),
            last_result_items: Vec::new(),
        }
    }

    pub fn push_message(
        &mut self,
        msg_id: u64,
        role: Role,
        content: String,
        tool_call: Option<ToolCallRecord>,
        tool_result: Option<ToolResultRecord>,
        task_id: Option<u64>,
    ) {
        let now = epoch_secs();
        self.updated_secs = now;
        if role == Role::User && self.title == "New conversation" && !content.trim().is_empty() {
            let clean: String = content.trim().chars().take(42).collect();
            self.title = if content.trim().chars().count() > 42 {
                format!("{clean}…")
            } else {
                clean
            };
        }
        self.messages.push(Message {
            id: msg_id,
            conversation_id: self.id.clone(),
            role,
            content,
            timestamp_secs: now,
            tool_call,
            tool_result,
            task_id,
        });
        self.compact_if_needed();
    }

    /// Automatically compacts older turns into `summary` so providers receive bounded,
    /// high-signal context without losing earlier facts.
    pub fn compact_if_needed(&mut self) {
        if self.messages.len() <= SUMMARIZE_THRESHOLD {
            return;
        }
        let drain_count = self.messages.len().saturating_sub(MAX_RECENT_TURNS);
        let older: Vec<Message> = self.messages.drain(0..drain_count).collect();
        let mut lines = Vec::new();
        if !self.summary.is_empty() {
            lines.push(self.summary.clone());
        }
        for m in older {
            if matches!(m.role, Role::User | Role::Assistant) {
                let who = if m.role == Role::User { "User" } else { "Assistant" };
                let snippet: String = m.content.trim().chars().take(120).collect();
                if !snippet.is_empty() {
                    lines.push(format!("{who}: {snippet}"));
                }
            }
        }
        let joined = lines.join(" | ");
        // Keep summary bounded (~1200 chars, preserving the newest entries).
        if joined.chars().count() > 1200 {
            let tail: String = joined.chars().rev().take(1200).collect::<String>().chars().rev().collect();
            self.summary = tail;
        } else {
            self.summary = joined;
        }
    }

    /// Builds a bounded `(role, text)` turn list suitable for sending to any provider adapter.
    /// Separates durable conversation history from ephemeral observations.
    pub fn context_turns(&self, max_turns: usize) -> Vec<(Role, String)> {
        let mut out = Vec::new();
        if !self.summary.is_empty() {
            out.push((
                Role::System,
                format!("Earlier conversation summary: {}", self.summary),
            ));
        }
        if !self.pinned_facts.is_empty() {
            out.push((
                Role::System,
                format!("Key conversation facts: {}", self.pinned_facts.join("; ")),
            ));
        }
        if !self.last_result_items.is_empty() {
            let numbered: Vec<String> = self
                .last_result_items
                .iter()
                .enumerate()
                .map(|(i, s)| format!("{}. {}", i + 1, s))
                .collect();
            out.push((
                Role::System,
                format!("Last listed items (for references like 'the second one'): {}", numbered.join(" | ")),
            ));
        }
        let start = self.messages.len().saturating_sub(max_turns);
        for m in &self.messages[start..] {
            match m.role {
                Role::User | Role::Assistant => out.push((m.role, m.content.clone())),
                Role::Tool => {
                    if let Some(tr) = &m.tool_result {
                        out.push((
                            Role::Tool,
                            format!(
                                "Tool `{}` ({}): {}",
                                tr.name,
                                if tr.ok { "ok" } else { "error" },
                                tr.output
                            ),
                        ));
                    } else if let Some(tc) = &m.tool_call {
                        out.push((
                            Role::Assistant,
                            format!("Called tool `{}` with {}", tc.name, tc.arguments),
                        ));
                    }
                }
                Role::Observation => {
                    out.push((Role::System, format!("Observation: {}", m.content)));
                }
                Role::Error => {
                    out.push((Role::System, format!("Previous error: {}", m.content)));
                }
                Role::System => {}
            }
        }
        out
    }
}

impl ConversationStore {
    pub fn load() -> Self {
        let mut store: Self = match fs::read_to_string(store_path()) {
            Ok(txt) => serde_json::from_str(&txt).unwrap_or_default(),
            Err(_) => Self::default(),
        };
        if store.next_msg_id == 0 {
            store.next_msg_id = 1;
        }
        if store.conversations.is_empty() {
            let id = format!("conv-{}", epoch_secs());
            store.active_id = id.clone();
            store.conversations.push(Conversation::new(id));
        } else if !store.conversations.iter().any(|c| c.id == store.active_id) {
            store.active_id = store.conversations[0].id.clone();
        }
        store
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(store_path(), json);
        }
    }

    pub fn active(&self) -> &Conversation {
        self.conversations
            .iter()
            .find(|c| c.id == self.active_id)
            .unwrap_or(&self.conversations[0])
    }

    pub fn active_mut(&mut self) -> &mut Conversation {
        if !self.conversations.iter().any(|c| c.id == self.active_id) {
            let id = format!("conv-{}", epoch_secs());
            self.active_id = id.clone();
            self.conversations.push(Conversation::new(id));
        }
        let target = self.active_id.clone();
        self.conversations.iter_mut().find(|c| c.id == target).unwrap()
    }

    pub fn new_conversation(&mut self) -> String {
        let id = format!("conv-{}-{}", epoch_secs(), self.next_msg_id);
        self.next_msg_id += 1;
        self.conversations.push(Conversation::new(id.clone()));
        self.active_id = id.clone();
        while self.conversations.len() > MAX_CONVERSATIONS {
            self.conversations.remove(0);
        }
        self.save();
        id
    }

    pub fn select(&mut self, id: &str) -> bool {
        if self.conversations.iter().any(|c| c.id == id) {
            self.active_id = id.to_string();
            self.save();
            true
        } else {
            false
        }
    }

    pub fn delete(&mut self, id: &str) -> bool {
        let before = self.conversations.len();
        self.conversations.retain(|c| c.id != id);
        let removed = self.conversations.len() < before;
        if self.conversations.is_empty() {
            let nid = format!("conv-{}", epoch_secs());
            self.active_id = nid.clone();
            self.conversations.push(Conversation::new(nid));
        } else if self.active_id == id {
            self.active_id = self.conversations.last().unwrap().id.clone();
        }
        if removed {
            self.save();
        }
        removed
    }

    pub fn alloc_msg_id(&mut self) -> u64 {
        let id = self.next_msg_id.max(1);
        self.next_msg_id = id + 1;
        id
    }

    pub fn record_user(&mut self, text: &str, task_id: Option<u64>) {
        let id = self.alloc_msg_id();
        self.active_mut()
            .push_message(id, Role::User, text.to_string(), None, None, task_id);
    }

    pub fn record_assistant(&mut self, text: &str, task_id: Option<u64>) {
        let id = self.alloc_msg_id();
        self.active_mut()
            .push_message(id, Role::Assistant, text.to_string(), None, None, task_id);
    }

    pub fn record_tool_result(&mut self, call_id: String, name: String, ok: bool, output: String, task_id: Option<u64>) {
        let id = self.alloc_msg_id();
        let tr = ToolResultRecord { call_id, name, ok, output: output.clone() };
        self.active_mut()
            .push_message(id, Role::Tool, output, None, Some(tr), task_id);
    }

    pub fn record_observation(&mut self, text: &str, task_id: Option<u64>) {
        let id = self.alloc_msg_id();
        self.active_mut()
            .push_message(id, Role::Observation, text.to_string(), None, None, task_id);
    }

    pub fn record_error(&mut self, text: &str, task_id: Option<u64>) {
        let id = self.alloc_msg_id();
        self.active_mut()
            .push_message(id, Role::Error, crate::security::redact_secrets(text), None, None, task_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_context_and_compacts_long_history() {
        let mut store = ConversationStore {
            active_id: "c1".into(),
            next_msg_id: 1,
            conversations: vec![Conversation::new("c1".into())],
        };
        store.record_user("What is the weather in Mangaluru today?", Some(1));
        store.record_assistant("It is 30C and partly cloudy in Mangaluru.", Some(1));
        store.record_user("What about tomorrow?", Some(2));
        let turns = store.active().context_turns(10);
        assert_eq!(turns.len(), 3);
        assert!(turns[0].1.contains("Mangaluru"));
        assert!(turns[2].1.contains("tomorrow"));

        // Exceed SUMMARIZE_THRESHOLD to verify compaction keeps summary & bounds messages.
        for i in 0..32 {
            store.record_user(&format!("Turn {i}"), None);
        }
        assert!(store.active().messages.len() <= SUMMARIZE_THRESHOLD);
        assert!(!store.active().summary.is_empty());
        assert!(store.active().context_turns(12).iter().any(|(r, t)| *r == Role::System && t.contains("Earlier conversation summary")));
    }

    #[test]
    fn manages_multiple_conversations_and_last_items() {
        let mut store = ConversationStore::default();
        store.next_msg_id = 1;
        store.conversations = vec![Conversation::new("a".into())];
        store.active_id = "a".into();
        store.active_mut().last_result_items = vec!["First item".into(), "Second item".into()];
        let turns = store.active().context_turns(6);
        assert!(turns[0].1.contains("2. Second item"));

        // Create second conversation without losing first.
        let b = "b".to_string();
        store.conversations.push(Conversation::new(b.clone()));
        store.active_id = b.clone();
        assert_eq!(store.active().id, "b");
        assert!(store.conversations.iter().any(|c| c.id == "a"));
    }

    #[test]
    fn json_round_trip_preserves_messages_and_results() {
        let mut store = ConversationStore {
            active_id: "rt".into(),
            next_msg_id: 1,
            conversations: vec![Conversation::new("rt".into())],
        };
        store.record_user("Search weather in Mangaluru", Some(7));
        store.record_tool_result("c1".into(), "get_weather".into(), true, "30C sunny".into(), Some(7));
        store.record_assistant("It is 30C and sunny.", Some(7));
        let json = serde_json::to_string(&store).unwrap();
        let decoded: ConversationStore = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.active_id, "rt");
        assert_eq!(decoded.active().messages.len(), 3);
        assert_eq!(decoded.active().messages[1].tool_result.as_ref().unwrap().name, "get_weather");
        assert_eq!(decoded.active().messages[2].content, "It is 30C and sunny.");
    }
}
