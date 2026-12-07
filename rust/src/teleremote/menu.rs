//! ESSENTIAL PROCESS:
//! Defines the interactive Telegram menu Action models, callback handler map builder,
//! label collision disambiguation, and JSON menu serializer for Rust TeleClient.
//!
//! DATA FLOW:
//! 1. Input: Action trees registered on TeleClient and optional OpenMFE priority.
//! 2. Logic: Counts colliding leaf labels, registers full-path callbacks, and serializes rows.
//! 3. Output: Telegram-compatible JSON menu strings and command callback maps.
//!
//! KEY PARAMETERS:
//! - Action: Fluent menu element supporting nested sub_menu, input_prompt, and async callback.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

//-----------------------------------------------------------------------------------------------

pub type CallbackResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;
pub type ActionCallback =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = CallbackResult> + Send>> + Send + Sync>;

/// Action defines a single interactive element in the Telegram UI.
#[derive(Clone)]
pub struct Action {
    pub label: String,
    pub order: i32,
    pub sub_menu: Vec<Action>,
    pub input_prompt: String,
    pub callback: Option<ActionCallback>,
}

//-----------------------------------------------------------------------------------------------

impl Action {
    pub fn new(label: &str) -> Self {
        Self {
            label: label.to_string(),
            order: 0,
            sub_menu: Vec::new(),
            input_prompt: String::new(),
            callback: None,
        }
    }

    pub fn with_order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    pub fn with_callback<F, Fut>(mut self, cb: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = CallbackResult> + Send + 'static,
    {
        self.callback = Some(Arc::new(move |input| Box::pin(cb(input))));
        self
    }

    pub fn with_input_prompt(mut self, prompt: &str) -> Self {
        self.input_prompt = prompt.to_string();
        self
    }

    pub fn with_sub_menu(mut self, sub_menu: Vec<Action>) -> Self {
        self.sub_menu = sub_menu;
        self
    }
}

//-----------------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Debug, Clone)]
struct BtnDef {
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    order: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cmd_type: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payload: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    menu: Option<Vec<RowDef>>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct RowDef {
    #[serde(skip_serializing_if = "Option::is_none")]
    order: Option<i32>,
    buttons: Vec<BtnDef>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct MenuEnvelope {
    priority: i32,
    rows: Vec<RowDef>,
}

//-----------------------------------------------------------------------------------------------

pub(crate) fn join_action_path(prefix: &str, label: &str) -> String {
    if prefix.is_empty() {
        label.to_string()
    } else {
        format!("{}/{}", prefix, label)
    }
}

//-----------------------------------------------------------------------------------------------

pub(crate) fn count_leaf_labels(actions: &[Action], counts: &mut HashMap<String, usize>) {
    for action in actions {
        if action.sub_menu.is_empty() && action.callback.is_some() {
            *counts.entry(action.label.clone()).or_insert(0) += 1;
        }
        if !action.sub_menu.is_empty() {
            count_leaf_labels(&action.sub_menu, counts);
        }
    }
}

//-----------------------------------------------------------------------------------------------

fn register_handlers_recursive(
    action: &Action,
    prefix: &str,
    counts: &HashMap<String, usize>,
    handlers: &mut HashMap<String, ActionCallback>,
) {
    let full_path = join_action_path(prefix, &action.label);
    if action.sub_menu.is_empty()
        && let Some(ref cb) = action.callback
    {
        handlers.insert(full_path.clone(), cb.clone());
        if counts.get(&action.label).copied().unwrap_or(0) <= 1 {
            handlers.insert(action.label.clone(), cb.clone());
        }
    }
    for sub in &action.sub_menu {
        register_handlers_recursive(sub, &full_path, counts, handlers);
    }
}

//-----------------------------------------------------------------------------------------------

pub(crate) fn rebuild_handlers(
    actions: &[Action],
    handlers: &mut HashMap<String, ActionCallback>,
) {
    handlers.clear();
    let mut counts = HashMap::new();
    count_leaf_labels(actions, &mut counts);
    for action in actions {
        register_handlers_recursive(action, "", &counts, handlers);
    }
}

//-----------------------------------------------------------------------------------------------

fn convert_action_to_btn(
    action: &Action,
    prefix: &str,
    counts: &HashMap<String, usize>,
) -> BtnDef {
    let full_path = join_action_path(prefix, &action.label);
    let mut btn = BtnDef {
        label: action.label.clone(),
        order: if action.order > 0 { Some(action.order) } else { None },
        cmd_type: None,
        payload: None,
        input_prompt: if !action.input_prompt.is_empty() {
            Some(action.input_prompt.clone())
        } else {
            None
        },
        menu: None,
    };

    if !action.sub_menu.is_empty() || action.callback.is_none() {
        let mut sub_rows = Vec::with_capacity(action.sub_menu.len());
        for sub_a in &action.sub_menu {
            let sub_btn = convert_action_to_btn(sub_a, &full_path, counts);
            sub_rows.push(RowDef {
                order: if sub_a.order > 0 { Some(sub_a.order) } else { None },
                buttons: vec![sub_btn],
            });
        }
        btn.menu = Some(sub_rows);
    } else {
        btn.cmd_type = Some(99);
        if counts.get(&action.label).copied().unwrap_or(0) > 1 {
            btn.payload = Some(full_path);
        } else {
            btn.payload = Some(action.label.clone());
        }
    }

    btn
}

//-----------------------------------------------------------------------------------------------

pub(crate) fn build_menu_json(actions: &[Action], priority: i32) -> String {
    let mut counts = HashMap::new();
    count_leaf_labels(actions, &mut counts);
    let mut rows = Vec::with_capacity(actions.len());
    for action in actions {
        let btn = convert_action_to_btn(action, "", &counts);
        rows.push(RowDef {
            order: if action.order > 0 { Some(action.order) } else { None },
            buttons: vec![btn],
        });
    }
    if priority > 0 {
        serde_json::to_string(&MenuEnvelope { priority, rows }).unwrap_or_else(|_| "[]".to_string())
    } else {
        serde_json::to_string(&rows).unwrap_or_else(|_| "[]".to_string())
    }
}
