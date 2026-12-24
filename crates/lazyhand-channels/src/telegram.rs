use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use lazyhand_policy::{
    ApprovalDecision, ApprovalOutcome, ApprovalScope, InputKind, InteractionChannel,
    InteractionPayload, InteractionRequest, InteractionResponse, PROMPT_CLEANUP_CAP, PlanDecision,
    PromptEnd, StepDebugAction,
};
use serde_json::Value;
use teloxide_core::errors::ApiError;
use teloxide_core::prelude::*;
use teloxide_core::types::{
    AllowedUpdate, CallbackQuery, CallbackQueryId, ChatId, ForceReply, InlineKeyboardButton,
    InlineKeyboardMarkup, Message, MessageId, ReplyMarkup, UpdateKind,
};
use teloxide_core::{Bot, RequestError};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub const DEFAULT_API_BASE: &str = "https://api.telegram.org";
const CALLBACK_LIMIT: usize = 64;
const MAX_TEXT_CHARS: usize = 4000;
const MAX_BUTTON_CHARS: usize = 64;
const RETRY_LIMIT: u8 = 4;

pub struct TelegramConfig {
    pub bot_token: String,
    pub allowed_chat_ids: Vec<i64>,
    pub api_base_url: String,
    pub poll_timeout: Duration,
    pub request_timeout: Duration,
}

#[derive(Clone)]
enum PromptKind {
    Approval,
    Confirm,
    Choice(Vec<String>),
    Text,
    PlanReview { content: String },
    StepDebug,
}

struct Pending {
    token: String,
    kind: PromptKind,
    text: String,
    messages: Vec<(i64, i64)>,
    notify: Option<oneshot::Sender<InteractionResponse>>,
}

struct State {
    pending: HashMap<String, Pending>,
    by_token: HashMap<String, String>,
    expired: HashSet<String>,
    resolved: HashSet<String>,
    offset: i64,
}

struct Inner {
    bot: Bot,
    token: Zeroizing<String>,
    allowed: HashSet<i64>,
    poll_timeout: Duration,
    request_timeout: Duration,
    state: Mutex<State>,
    stop: CancellationToken,
}

pub struct TelegramInteractionChannel {
    inner: Arc<Inner>,
}

impl Drop for TelegramInteractionChannel {
    fn drop(&mut self) {
        self.inner.stop.cancel();
    }
}

impl TelegramInteractionChannel {
    pub async fn connect(config: TelegramConfig) -> Result<Arc<Self>, String> {
        let inner = Arc::new(Inner::new(config)?);
        if let Err(err) = inner.poll_once().await
            && inner.is_auth_failure(&err)
        {
            inner.stop.cancel();
            return Err("telegram bot token was rejected".into());
        }
        let poller = Arc::clone(&inner);
        tokio::spawn(async move { poller.run().await });
        Ok(Arc::new(Self { inner }))
    }
}

impl Inner {
    fn new(config: TelegramConfig) -> Result<Self, String> {
        let token = config.bot_token.trim().to_string();
        if token.is_empty() || token.chars().any(char::is_whitespace) {
            return Err("telegram bot token is empty".into());
        }
        let allowed: HashSet<i64> = config
            .allowed_chat_ids
            .into_iter()
            .filter(|id| *id != 0)
            .collect();
        if allowed.is_empty() {
            return Err("telegram allowed_chat_ids must name at least one chat".into());
        }
        let poll_secs = config.poll_timeout.as_secs();
        if poll_secs > 50 {
            return Err("telegram poll_timeout_secs must be from 0 to 50".into());
        }
        if config.request_timeout.is_zero() {
            return Err("telegram request_timeout must be greater than zero".into());
        }
        let api_base = config.api_base_url.trim().trim_end_matches('/').to_string();
        if !(api_base.starts_with("https://") || api_base.starts_with("http://")) {
            return Err("telegram api_base_url must be an http(s) URL".into());
        }
        let api_url = url::Url::parse(&api_base)
            .map_err(|err| redact(&token, &format!("telegram api_base_url is invalid: {err}")))?;
        let bot = Bot::new(token.clone()).set_api_url(api_url);
        Ok(Self {
            bot,
            token: Zeroizing::new(token),
            allowed,
            poll_timeout: config.poll_timeout,
            request_timeout: config.request_timeout,
            state: Mutex::new(State {
                pending: HashMap::new(),
                by_token: HashMap::new(),
                expired: HashSet::new(),
                resolved: HashSet::new(),
                offset: 0,
            }),
            stop: CancellationToken::new(),
        })
    }

    async fn run(&self) {
        let mut backoff = Duration::from_millis(200);
        while !self.stop.is_cancelled() {
            match self.poll_once().await {
                Ok(()) => backoff = Duration::from_millis(200),
                Err(err) => {
                    if self.stop.is_cancelled() {
                        break;
                    }
                    tracing::debug!(error = %err, "telegram getUpdates failed");
                    if !sleep_or_stop(&self.stop, backoff).await {
                        break;
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                }
            }
        }
    }

    async fn poll_once(&self) -> Result<(), String> {
        if self.stop.is_cancelled() {
            return Err("stopped".into());
        }
        let offset = self.state.lock().unwrap().offset;
        let poll_secs = u32::try_from(self.poll_timeout.as_secs()).unwrap_or(50);
        let timeout = self.poll_timeout + self.request_timeout;
        let updates = self
            .execute(timeout, || {
                let bot = self.bot.clone();
                async move {
                    let mut request = bot
                        .get_updates()
                        .timeout(poll_secs)
                        .allowed_updates([AllowedUpdate::CallbackQuery, AllowedUpdate::Message]);
                    if offset > 0 {
                        request = request.offset(i32::try_from(offset).unwrap_or(i32::MAX));
                    }
                    request.await
                }
            })
            .await?;
        let mut next_offset = offset;
        for update in &updates {
            next_offset = next_offset.max(i64::from(update.id.0).saturating_add(1));
        }
        if next_offset > offset {
            self.state.lock().unwrap().offset = next_offset;
        }
        for update in updates {
            self.handle_update(update.kind).await;
        }
        if next_offset == offset && !self.stop.is_cancelled() {
            let _ = sleep_or_stop(&self.stop, Duration::from_millis(15)).await;
        }
        Ok(())
    }

    async fn handle_update(&self, kind: UpdateKind) {
        match kind {
            UpdateKind::CallbackQuery(callback) => self.handle_callback(callback).await,
            UpdateKind::Message(message) => self.handle_message(&message).await,
            _ => {}
        }
    }

    async fn handle_callback(&self, callback: CallbackQuery) {
        let query_id = callback.id.0;
        let chat_id = callback.message.as_ref().map(|message| message.chat().id.0);
        let data = callback.data.unwrap_or_default();
        let Some(chat_id) = chat_id else {
            self.answer(&query_id, "Expired", true).await;
            return;
        };
        if !self.allowed.contains(&chat_id) {
            self.answer(&query_id, "Unauthorized", true).await;
            return;
        }
        let Some((token, action)) = data.split_once(':') else {
            self.answer(&query_id, "Expired", true).await;
            return;
        };
        let token = token.to_string();
        let action = action.to_string();
        let lookup = {
            let state = self.state.lock().unwrap();
            if state.resolved.contains(&token) {
                Lookup::Resolved
            } else if state.expired.contains(&token) {
                Lookup::Expired
            } else if let Some(request_id) = state.by_token.get(&token).cloned() {
                Lookup::Pending(request_id)
            } else {
                Lookup::Expired
            }
        };
        let request_id = match lookup {
            Lookup::Resolved => {
                self.answer(&query_id, "Already resolved", true).await;
                return;
            }
            Lookup::Expired => {
                self.answer(&query_id, "Expired", true).await;
                return;
            }
            Lookup::Pending(request_id) => request_id,
        };
        let Some(kind) = self.pending_kind(&request_id) else {
            self.answer(&query_id, "Already resolved", true).await;
            return;
        };
        let Some(response) = decode_action(&kind, &action) else {
            self.answer(&query_id, "Unrecognized", true).await;
            return;
        };
        if !self.accept(&request_id, response.clone()) {
            let expired = self.state.lock().unwrap().expired.contains(&token);
            self.answer(
                &query_id,
                if expired {
                    "Expired"
                } else {
                    "Already resolved"
                },
                true,
            )
            .await;
            return;
        }
        self.answer(&query_id, answer_label(&response), false).await;
    }

    async fn handle_message(&self, message: &Message) {
        let chat_id = message.chat.id.0;
        if !self.allowed.contains(&chat_id) {
            return;
        }
        let Some(text) = message.text() else {
            return;
        };
        let text = text.trim();
        if text.is_empty() || text.starts_with('/') {
            return;
        }
        let reply_to = message
            .reply_to_message()
            .map(|reply| i64::from(reply.id.0));
        let Some(request_id) = self.text_reply_id(chat_id, reply_to) else {
            return;
        };
        let response = match self.pending_kind(&request_id) {
            Some(PromptKind::PlanReview { content }) => InteractionResponse::PlanReview {
                decision: PlanDecision::Deny,
                content,
                feedback: Some(text.to_string()),
                source: None,
            },
            _ => InteractionResponse::UserInput {
                status: lazyhand_policy::InputStatus::Answered,
                value: Value::String(text.to_string()),
                source: None,
            },
        };
        let _ = self.accept(&request_id, response);
    }

    fn pending_kind(&self, request_id: &str) -> Option<PromptKind> {
        self.state
            .lock()
            .unwrap()
            .pending
            .get(request_id)
            .map(|pending| pending.kind.clone())
    }

    fn accept(&self, request_id: &str, response: InteractionResponse) -> bool {
        let tx = {
            let mut state = self.state.lock().unwrap();
            let Some(pending) = state.pending.get_mut(request_id) else {
                return false;
            };
            let Some(tx) = pending.notify.take() else {
                return false;
            };
            let token = pending.token.clone();
            state.resolved.insert(token);
            tx
        };
        let _ = tx.send(response);
        true
    }

    fn text_reply_id(&self, chat_id: i64, reply_to: Option<i64>) -> Option<String> {
        let state = self.state.lock().unwrap();
        let matches = |pending: &Pending| {
            let text_reply = matches!(
                pending.kind,
                PromptKind::Text | PromptKind::PlanReview { .. }
            );
            if !text_reply {
                return false;
            };
            if pending.notify.is_none() {
                return false;
            }
            if let Some(reply) = reply_to {
                return pending
                    .messages
                    .iter()
                    .any(|(chat, message_id)| *chat == chat_id && *message_id == reply);
            }
            pending.messages.iter().any(|(chat, _)| *chat == chat_id)
        };
        if reply_to.is_none() {
            let hits = state
                .pending
                .iter()
                .filter(|(_, pending)| matches(pending))
                .count();
            if hits != 1 {
                return None;
            }
        }
        state
            .pending
            .iter()
            .find(|(_, pending)| matches(pending))
            .map(|(id, _)| id.clone())
    }

    fn take(&self, request_id: &str) -> Option<Pending> {
        let mut state = self.state.lock().unwrap();
        let pending = state.pending.remove(request_id)?;
        state.by_token.remove(&pending.token);
        Some(pending)
    }

    async fn expire(&self, request_id: &str) {
        let Some(pending) = self.take(request_id) else {
            return;
        };
        self.state
            .lock()
            .unwrap()
            .expired
            .insert(pending.token.clone());
        self.edit_messages(&pending, "Expired").await;
    }

    async fn close(&self, request_id: &str, status: &str) {
        let Some(pending) = self.take(request_id) else {
            return;
        };
        self.state
            .lock()
            .unwrap()
            .resolved
            .insert(pending.token.clone());
        self.edit_messages(&pending, status).await;
    }

    async fn edit_messages(&self, pending: &Pending, status: &str) {
        let text = truncate_chars(&format!("{}\n\n{status}", pending.text), MAX_TEXT_CHARS);
        for (chat_id, message_id) in &pending.messages {
            let Ok(message_id) = i32::try_from(*message_id) else {
                continue;
            };
            let bot = self.bot.clone();
            let text = text.clone();
            if let Err(err) = self
                .execute(self.cleanup_timeout(), || {
                    let bot = bot.clone();
                    let text = text.clone();
                    async move {
                        bot.edit_message_text(ChatId(*chat_id), MessageId(message_id), text)
                            .reply_markup(InlineKeyboardMarkup::default())
                            .await
                    }
                })
                .await
            {
                tracing::debug!(error = %err, "telegram editMessageText failed");
            }
        }
    }

    async fn answer(&self, query_id: &str, text: &str, alert: bool) {
        if query_id.is_empty() {
            return;
        }
        let bot = self.bot.clone();
        let query_id = CallbackQueryId(query_id.to_string());
        let text = truncate_chars(text, 180);
        if let Err(err) = self
            .execute(self.cleanup_timeout(), || {
                let bot = bot.clone();
                let query_id = query_id.clone();
                let text = text.clone();
                async move {
                    bot.answer_callback_query(query_id)
                        .text(text)
                        .show_alert(alert)
                        .await
                }
            })
            .await
        {
            tracing::debug!(error = %err, "telegram answerCallbackQuery failed");
        }
    }

    async fn send_message(
        &self,
        chat_id: i64,
        text: &str,
        markup: ReplyMarkup,
    ) -> Result<i64, String> {
        let bot = self.bot.clone();
        let text = text.to_string();
        let message = self
            .execute(self.request_timeout, || {
                let bot = bot.clone();
                let text = text.clone();
                let markup = markup.clone();
                async move {
                    bot.send_message(ChatId(chat_id), text)
                        .reply_markup(markup)
                        .await
                }
            })
            .await?;
        Ok(i64::from(message.id.0))
    }

    async fn execute<F, Fut, T>(&self, timeout: Duration, mut send: F) -> Result<T, String>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, RequestError>>,
    {
        let mut attempts = 0;
        loop {
            attempts += 1;
            let outcome = tokio::select! {
                _ = self.stop.cancelled() => return Err("stopped".into()),
                result = tokio::time::timeout(timeout, send()) => result,
            };
            match outcome {
                Err(_) => return Err("telegram request timed out".into()),
                Ok(Ok(value)) => return Ok(value),
                Ok(Err(RequestError::RetryAfter(wait))) if attempts < RETRY_LIMIT => {
                    if !sleep_or_stop(&self.stop, wait.duration()).await {
                        return Err("stopped".into());
                    }
                }
                Ok(Err(err)) => return Err(self.describe(&err)),
            }
        }
    }

    fn cleanup_timeout(&self) -> Duration {
        self.request_timeout.min(PROMPT_CLEANUP_CAP)
    }

    fn describe(&self, err: &RequestError) -> String {
        redact(self.token.as_str(), &err.to_string())
    }

    fn is_auth_failure(&self, err: &str) -> bool {
        let lower = err.to_ascii_lowercase();
        lower.contains("invalid bot token")
            || lower.contains("unauthorized")
            || lower.contains("401")
            || err.contains(&ApiError::InvalidToken.to_string())
    }
}

enum Lookup {
    Pending(String),
    Resolved,
    Expired,
}

fn decode_action(kind: &PromptKind, action: &str) -> Option<InteractionResponse> {
    match kind {
        PromptKind::Approval => match action {
            "1" => Some(decision(ApprovalOutcome::Approved, ApprovalScope::Once)),
            "a" => Some(decision(ApprovalOutcome::Approved, ApprovalScope::Run)),
            "n" => Some(decision(ApprovalOutcome::Denied, ApprovalScope::Once)),
            _ => None,
        },
        PromptKind::Confirm => match action {
            "y" => Some(answered(Value::Bool(true))),
            "n" => Some(answered(Value::Bool(false))),
            _ => None,
        },
        PromptKind::Choice(options) => {
            let index = action.strip_prefix('c')?.parse::<usize>().ok()?;
            let option = options.get(index)?.clone();
            Some(answered(Value::String(option)))
        }
        PromptKind::Text => None,
        PromptKind::PlanReview { content } => match action {
            "a" => Some(InteractionResponse::PlanReview {
                decision: PlanDecision::Accept,
                content: content.clone(),
                feedback: None,
                source: None,
            }),
            "n" => Some(InteractionResponse::PlanReview {
                decision: PlanDecision::Deny,
                content: content.clone(),
                feedback: None,
                source: None,
            }),
            _ => None,
        },
        PromptKind::StepDebug => match action {
            "c" => Some(InteractionResponse::StepDebug {
                action: StepDebugAction::Continue,
                note: None,
                source: None,
            }),
            "s" => Some(InteractionResponse::StepDebug {
                action: StepDebugAction::Skip { value: None },
                note: None,
                source: None,
            }),
            "n" => Some(InteractionResponse::StepDebug {
                action: StepDebugAction::Abort,
                note: None,
                source: None,
            }),
            _ => None,
        },
    }
}

fn decision(outcome: ApprovalOutcome, scope: ApprovalScope) -> InteractionResponse {
    ApprovalDecision {
        outcome,
        scope,
        persist: None,
        source: None,
    }
    .into()
}

fn answered(value: Value) -> InteractionResponse {
    InteractionResponse::UserInput {
        status: lazyhand_policy::InputStatus::Answered,
        value,
        source: None,
    }
}

fn answer_label(response: &InteractionResponse) -> &'static str {
    match response {
        InteractionResponse::Approval { outcome, .. } => match outcome {
            ApprovalOutcome::Approved => "Approved",
            ApprovalOutcome::Denied => "Denied",
            _ => "Resolved",
        },
        _ => "Answered",
    }
}

fn callback_data(token: &str, action: &str) -> Option<String> {
    let data = format!("{token}:{action}");
    (data.len() <= CALLBACK_LIMIT).then_some(data)
}

fn new_token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let tick = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("{:016x}", tick ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

fn approval_markup(token: &str) -> Option<InlineKeyboardMarkup> {
    Some(InlineKeyboardMarkup::new([[
        button("Approve once", &callback_data(token, "1")?),
        button("Approve run", &callback_data(token, "a")?),
        button("Deny", &callback_data(token, "n")?),
    ]]))
}

fn plan_markup(token: &str) -> Option<InlineKeyboardMarkup> {
    Some(InlineKeyboardMarkup::new([[
        button("Accept", &callback_data(token, "a")?),
        button("Deny", &callback_data(token, "n")?),
    ]]))
}

fn debug_markup(token: &str) -> Option<InlineKeyboardMarkup> {
    Some(InlineKeyboardMarkup::new([[
        button("Continue", &callback_data(token, "c")?),
        button("Skip", &callback_data(token, "s")?),
        button("Abort", &callback_data(token, "n")?),
    ]]))
}

fn confirm_markup(token: &str) -> Option<InlineKeyboardMarkup> {
    Some(InlineKeyboardMarkup::new([[
        button("Yes", &callback_data(token, "y")?),
        button("No", &callback_data(token, "n")?),
    ]]))
}

fn choice_markup(token: &str, options: &[String]) -> Option<InlineKeyboardMarkup> {
    let mut rows = Vec::new();
    for (index, option) in options.iter().enumerate() {
        let action = format!("c{index}");
        rows.push(vec![button(option, &callback_data(token, &action)?)]);
    }
    Some(InlineKeyboardMarkup::new(rows))
}

fn button(text: &str, data: &str) -> InlineKeyboardButton {
    InlineKeyboardButton::callback(truncate_chars(text, MAX_BUTTON_CHARS), data.to_string())
}

fn approval_text(req: &lazyhand_policy::ApprovalRequest) -> String {
    let target = req
        .action
        .as_ref()
        .map(|action| format!("{} ({})", action.kind(), action.target_summary()))
        .unwrap_or_else(|| format!("{:?}", req.kind));
    truncate_chars(
        &format!("Approval\n{target}\n{}\nRun {}", req.reason, req.run_id),
        MAX_TEXT_CHARS,
    )
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn redact(token: &str, text: &str) -> String {
    if token.is_empty() {
        text.to_string()
    } else {
        text.replace(token, "[redacted]")
    }
}

async fn sleep_or_stop(stop: &CancellationToken, delay: Duration) -> bool {
    tokio::select! {
        _ = stop.cancelled() => false,
        _ = tokio::time::sleep(delay) => true,
    }
}

fn closed_for(req: &InteractionRequest, timed_out: bool) -> InteractionResponse {
    InteractionResponse::closed_for(&req.payload, timed_out)
}

#[async_trait]
impl InteractionChannel for TelegramInteractionChannel {
    fn id(&self) -> &str {
        "telegram"
    }

    fn records_answer(&self) -> bool {
        true
    }

    async fn request(&self, req: InteractionRequest, _deadline: Duration) -> InteractionResponse {
        let token = new_token();
        let (kind, text, markup) = match &req.payload {
            InteractionPayload::Approval { request, .. } => {
                let Some(markup) = approval_markup(&token) else {
                    return closed_for(&req, false);
                };
                (
                    PromptKind::Approval,
                    approval_text(request),
                    ReplyMarkup::InlineKeyboard(markup),
                )
            }
            InteractionPayload::PlanReview {
                title,
                summary,
                content,
                path_hint,
            } => {
                let Some(markup) = plan_markup(&token) else {
                    return closed_for(&req, false);
                };
                let mut text = format!("Plan\n{title}");
                if let Some(summary) = summary {
                    text.push('\n');
                    text.push_str(summary);
                }
                if let Some(path) = path_hint {
                    text.push_str(&format!("\nSave hint: {path}"));
                }
                text.push('\n');
                text.push_str(content);
                text.push_str("\nReply with feedback to deny, or use Accept / Deny.");
                (
                    PromptKind::PlanReview {
                        content: content.clone(),
                    },
                    truncate_chars(&text, MAX_TEXT_CHARS),
                    ReplyMarkup::InlineKeyboard(markup),
                )
            }
            InteractionPayload::StepDebug { name, input, prior } => {
                let Some(markup) = debug_markup(&token) else {
                    return closed_for(&req, false);
                };
                let mut text = format!("Debug step `{name}`");
                if let Some(input) = input {
                    text.push_str(&format!("\nInput: {input}"));
                }
                text.push_str(&format!("\nPrior: {prior}"));
                (
                    PromptKind::StepDebug,
                    truncate_chars(&text, MAX_TEXT_CHARS),
                    ReplyMarkup::InlineKeyboard(markup),
                )
            }
            InteractionPayload::UserInput { prompt, input } => {
                let text = truncate_chars(&format!("Input\n{prompt}"), MAX_TEXT_CHARS);
                let markup = match input.kind {
                    InputKind::Text => ReplyMarkup::ForceReply(ForceReply::new()),
                    InputKind::Confirm => match confirm_markup(&token) {
                        Some(markup) => ReplyMarkup::InlineKeyboard(markup),
                        None => return closed_for(&req, false),
                    },
                    InputKind::Choice => match choice_markup(&token, &input.options) {
                        Some(markup) => ReplyMarkup::InlineKeyboard(markup),
                        None => return closed_for(&req, false),
                    },
                };
                let kind = match input.kind {
                    InputKind::Text => PromptKind::Text,
                    InputKind::Confirm => PromptKind::Confirm,
                    InputKind::Choice => PromptKind::Choice(input.options.clone()),
                };
                (kind, text, markup)
            }
        };
        let (tx, rx) = oneshot::channel();
        {
            let mut state = self.inner.state.lock().unwrap();
            state.by_token.insert(token.clone(), req.request_id.clone());
            state.pending.insert(
                req.request_id.clone(),
                Pending {
                    token,
                    kind,
                    text: text.clone(),
                    messages: Vec::new(),
                    notify: Some(tx),
                },
            );
        }
        let chats: Vec<i64> = self.inner.allowed.iter().copied().collect();
        let request_id = req.request_id.clone();
        let payload = req.payload.clone();
        let send = async {
            let mut delivered = false;
            for chat_id in chats {
                match self
                    .inner
                    .send_message(chat_id, &text, markup.clone())
                    .await
                {
                    Ok(message_id) => {
                        delivered = true;
                        if let Some(pending) = self
                            .inner
                            .state
                            .lock()
                            .unwrap()
                            .pending
                            .get_mut(&request_id)
                        {
                            pending.messages.push((chat_id, message_id));
                        }
                    }
                    Err(err) => tracing::debug!(error = %err, "telegram sendMessage failed"),
                }
            }
            if !delivered {
                self.inner.take(&request_id);
                return InteractionResponse::closed_for(&payload, false);
            }
            rx.await
                .unwrap_or_else(|_| InteractionResponse::closed_for(&payload, false))
        };
        send.await
    }

    async fn finish(&self, request_id: &str, end: PromptEnd) {
        match end {
            PromptEnd::Expired => self.inner.expire(request_id).await,
            PromptEnd::Cancelled => self.inner.close(request_id, "Cancelled").await,
            PromptEnd::Answered { resolution, source } => {
                let text = match source.as_deref() {
                    Some(source) if source != self.id() => {
                        format!("Resolved: {resolution} via {source}")
                    }
                    _ => format!("Resolved: {resolution}"),
                };
                self.inner.close(request_id, &text).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::time::{Duration, Instant};

    use lazyhand_policy::{
        ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalScope, InputKind, InputSpec,
        InputStatus, InteractionPayload, InteractionRequest, PROMPT_CLEANUP_CAP,
    };
    use serde_json::{Value, json};
    use tracing_subscriber::fmt::MakeWriter;
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::method};

    use super::*;

    struct Queued {
        id: i64,
        body: Value,
    }

    struct ApiState {
        sends: Mutex<Vec<Value>>,
        answers: Mutex<Vec<Value>>,
        edits: Mutex<Vec<Value>>,
        updates: Mutex<Vec<Queued>>,
        paths: Mutex<Vec<String>>,
        next_id: AtomicI64,
        unauthorized: bool,
        hang_edits: bool,
    }

    #[derive(Clone)]
    struct SharedApi(Arc<ApiState>);

    impl SharedApi {
        fn new() -> Self {
            Self::with_auth(false)
        }

        fn unauthorized() -> Self {
            Self::with_auth(true)
        }

        fn hanging_edits() -> Self {
            Self(Arc::new(ApiState {
                sends: Mutex::new(Vec::new()),
                answers: Mutex::new(Vec::new()),
                edits: Mutex::new(Vec::new()),
                updates: Mutex::new(Vec::new()),
                paths: Mutex::new(Vec::new()),
                next_id: AtomicI64::new(1),
                unauthorized: false,
                hang_edits: true,
            }))
        }

        fn with_auth(unauthorized: bool) -> Self {
            Self(Arc::new(ApiState {
                sends: Mutex::new(Vec::new()),
                answers: Mutex::new(Vec::new()),
                edits: Mutex::new(Vec::new()),
                updates: Mutex::new(Vec::new()),
                paths: Mutex::new(Vec::new()),
                next_id: AtomicI64::new(1),
                unauthorized,
                hang_edits: false,
            }))
        }

        fn push_callback(&self, chat_id: i64, data: &str) {
            let id = self.0.next_id.fetch_add(1, Ordering::SeqCst);
            self.0.updates.lock().unwrap().push(Queued {
                id,
                body: json!({
                    "update_id": id,
                    "callback_query": {
                        "id": format!("cq-{id}"),
                        "from": {"id": chat_id, "is_bot": false, "first_name": "User"},
                        "message": message_json(chat_id, 70, "Approval"),
                        "chat_instance": "1",
                        "data": data
                    }
                }),
            });
        }

        fn push_text(&self, chat_id: i64, text: &str, reply_to: i64) {
            let id = self.0.next_id.fetch_add(1, Ordering::SeqCst);
            let mut message = message_json(chat_id, 80, text);
            message["reply_to_message"] = message_json(chat_id, reply_to, "Input");
            self.0.updates.lock().unwrap().push(Queued {
                id,
                body: json!({
                    "update_id": id,
                    "message": message
                }),
            });
        }
    }

    fn message_json(chat_id: i64, message_id: i64, text: &str) -> Value {
        json!({
            "message_id": message_id,
            "date": 1_700_000_000,
            "chat": {"id": chat_id, "type": "private", "first_name": "User"},
            "text": text
        })
    }

    impl Respond for SharedApi {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let path = request.url.path().to_ascii_lowercase();
            self.0.paths.lock().unwrap().push(path.clone());
            if self.0.unauthorized {
                return ResponseTemplate::new(401).set_body_json(json!({
                    "ok": false,
                    "error_code": 401,
                    "description": "Unauthorized"
                }));
            }
            let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
            if path.ends_with("/sendmessage") {
                self.0.sends.lock().unwrap().push(body.clone());
                let chat = body.get("chat_id").and_then(Value::as_i64).unwrap_or(1);
                let text = body.get("text").and_then(Value::as_str).unwrap_or("");
                return ok(message_json(chat, 70, text));
            }
            if path.ends_with("/getupdates") {
                let offset = body.get("offset").and_then(Value::as_i64).unwrap_or(0);
                let updates: Vec<Value> = self
                    .0
                    .updates
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|update| update.id >= offset)
                    .map(|update| update.body.clone())
                    .collect();
                return ok(Value::Array(updates));
            }
            if path.ends_with("/answercallbackquery") {
                self.0.answers.lock().unwrap().push(body);
                return ok(Value::Bool(true));
            }
            if path.ends_with("/editmessagetext") {
                if self.0.hang_edits {
                    return ResponseTemplate::new(200)
                        .set_delay(Duration::from_secs(30))
                        .set_body_json(json!({"ok": true, "result": message_json(1, 70, "late")}));
                }
                self.0.edits.lock().unwrap().push(body.clone());
                let chat = body.get("chat_id").and_then(Value::as_i64).unwrap_or(1);
                let text = body.get("text").and_then(Value::as_str).unwrap_or("");
                return ok(message_json(chat, 70, text));
            }
            ResponseTemplate::new(404)
        }
    }

    fn ok(result: Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": result}))
    }

    fn callback_datas(body: &Value) -> Vec<String> {
        body.pointer("/reply_markup/inline_keyboard")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|row| row.as_array().into_iter().flatten())
            .filter_map(|button| {
                button
                    .get("callback_data")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect()
    }

    fn button_data(body: &Value, label: &str) -> String {
        body.pointer("/reply_markup/inline_keyboard")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|row| row.as_array().into_iter().flatten())
            .find(|button| button.get("text").and_then(Value::as_str) == Some(label))
            .and_then(|button| button.get("callback_data").and_then(Value::as_str))
            .unwrap_or_else(|| panic!("missing button {label}"))
            .to_string()
    }

    async fn mount(api: SharedApi) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(api)
            .mount(&server)
            .await;
        server
    }

    async fn channel(server: &MockServer, chats: Vec<i64>) -> Arc<TelegramInteractionChannel> {
        channel_with_timeout(server, chats, Duration::from_secs(2)).await
    }

    async fn channel_with_timeout(
        server: &MockServer,
        chats: Vec<i64>,
        request_timeout: Duration,
    ) -> Arc<TelegramInteractionChannel> {
        TelegramInteractionChannel::connect(TelegramConfig {
            bot_token: "12345:abc".into(),
            allowed_chat_ids: chats,
            api_base_url: server.uri(),
            poll_timeout: Duration::from_secs(0),
            request_timeout,
        })
        .await
        .unwrap()
    }

    fn approval_req() -> InteractionRequest {
        InteractionRequest::new(
            "run-1",
            InteractionPayload::Approval {
                request: ApprovalRequest {
                    kind: ApprovalKind::Action,
                    action: None,
                    reason: "need access".into(),
                    run_id: "run-1".into(),
                    details: Value::Null,
                },
                allow_persist: false,
            },
            Duration::from_secs(2),
        )
    }

    async fn wait_until(mut ready: impl FnMut() -> bool) {
        let started = Instant::now();
        while !ready() {
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "timed out waiting for the telegram mock"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn assert_callback_budget(body: &Value) {
        let datas = callback_datas(body);
        assert!(!datas.is_empty());
        for data in datas {
            assert!(
                data.len() <= 64,
                "callback_data is {len} bytes: {data}",
                len = data.len()
            );
            assert!(data.len() <= 32, "callback_data should stay well under 64");
        }
    }

    fn cleared(edit: &Value) -> bool {
        edit.pointer("/reply_markup/inline_keyboard")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    }

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Captured {
        type Writer = Self;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    fn captured_logs() -> Captured {
        static LOGS: std::sync::OnceLock<Captured> = std::sync::OnceLock::new();
        LOGS.get_or_init(|| {
            let logs = Captured::default();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_writer(logs.clone())
                .with_ansi(false)
                .finish();
            let _ = tracing::subscriber::set_global_default(subscriber);
            logs
        })
        .clone()
    }

    #[test]
    fn approval_callback_data_stays_under_64_bytes() {
        let token = new_token();
        assert_eq!(token.len(), 16);
        for action in ["1", "a", "n", "y", "c0", "c100"] {
            let data = callback_data(&token, action).unwrap();
            assert!(data.len() <= 32, "{data}");
            assert!(data.len() <= 64);
        }
        let markup = approval_markup(&token).unwrap();
        assert_callback_budget(&json!({"reply_markup": markup}));
    }

    #[tokio::test]
    async fn rejected_token_fails_startup_without_leaking_the_token() {
        let api = SharedApi::unauthorized();
        let server = mount(api.clone()).await;
        let err = match TelegramInteractionChannel::connect(TelegramConfig {
            bot_token: "12345:abc".into(),
            allowed_chat_ids: vec![100],
            api_base_url: server.uri(),
            poll_timeout: Duration::from_secs(0),
            request_timeout: Duration::from_secs(2),
        })
        .await
        {
            Ok(_) => panic!("rejected token must fail startup"),
            Err(err) => err,
        };
        assert_eq!(err, "telegram bot token was rejected");
        assert!(!err.contains("12345:abc"));
        let paths = api.0.paths.lock().unwrap().clone();
        assert!(paths.iter().any(|path| path.contains("12345:abc")));
    }

    #[tokio::test]
    async fn connection_errors_and_debug_logs_omit_the_bot_token() {
        let logs = captured_logs();
        logs.0.lock().unwrap().clear();
        let connected = TelegramInteractionChannel::connect(TelegramConfig {
            bot_token: "12345:abc".into(),
            allowed_chat_ids: vec![100],
            api_base_url: "http://127.0.0.1:1".into(),
            poll_timeout: Duration::from_secs(0),
            request_timeout: Duration::from_millis(200),
        })
        .await;
        let Ok(channel) = connected else {
            panic!("network failure must not reject the token");
        };
        let described = channel
            .inner
            .execute(Duration::from_millis(200), || {
                let bot = channel.inner.bot.clone();
                async move { bot.get_updates().await }
            })
            .await
            .unwrap_err();
        assert!(!described.contains("12345:abc"), "{described}");
        wait_until(|| {
            String::from_utf8_lossy(&logs.0.lock().unwrap()).contains("telegram getUpdates failed")
        })
        .await;
        let text = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
        assert!(!text.contains("12345:abc"), "{text}");
        assert!(
            text.contains("[redacted]") || !text.contains("bot12345"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn callback_approves_once_and_clears_the_keyboard() {
        let api = SharedApi::new();
        let server = mount(api.clone()).await;
        let channel = channel(&server, vec![100]).await;
        let pending = tokio::spawn({
            let channel = Arc::clone(&channel);
            async move {
                lazyhand_policy::await_prompt(
                    channel.as_ref(),
                    approval_req(),
                    Duration::from_secs(2),
                    None,
                )
                .await
            }
        });
        wait_until(|| !api.0.sends.lock().unwrap().is_empty()).await;
        let sent = api.0.sends.lock().unwrap()[0].clone();
        let text = sent.get("text").and_then(Value::as_str).unwrap_or("");
        assert!(!text.contains("12345:abc"));
        assert!(text.contains("need access"));
        assert_callback_budget(&sent);
        let data = button_data(&sent, "Approve once");
        api.push_callback(100, &data);
        let response = pending.await.unwrap();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Approved,
                scope: ApprovalScope::Once,
                ..
            }
        ));
        wait_until(|| !api.0.edits.lock().unwrap().is_empty()).await;
        let edit = api.0.edits.lock().unwrap()[0].clone();
        assert!(cleared(&edit));
        assert!(
            edit.get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .contains("approved")
        );
        api.push_callback(100, &data);
        wait_until(|| {
            api.0.answers.lock().unwrap().iter().any(|answer| {
                answer.get("text").and_then(Value::as_str) == Some("Already resolved")
            })
        })
        .await;
    }

    #[tokio::test]
    async fn callback_denies() {
        let api = SharedApi::new();
        let server = mount(api.clone()).await;
        let channel = channel(&server, vec![100]).await;
        let pending = tokio::spawn({
            let channel = Arc::clone(&channel);
            async move {
                channel
                    .request(approval_req(), Duration::from_secs(2))
                    .await
            }
        });
        wait_until(|| !api.0.sends.lock().unwrap().is_empty()).await;
        let data = button_data(&api.0.sends.lock().unwrap()[0], "Deny");
        api.push_callback(100, &data);
        let response = pending.await.unwrap();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Denied,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn unauthorized_chat_is_rejected_and_a_later_allowlisted_chat_wins() {
        let api = SharedApi::new();
        let server = mount(api.clone()).await;
        let channel = channel(&server, vec![100]).await;
        let pending = tokio::spawn({
            let channel = Arc::clone(&channel);
            async move {
                channel
                    .request(approval_req(), Duration::from_secs(2))
                    .await
            }
        });
        wait_until(|| !api.0.sends.lock().unwrap().is_empty()).await;
        let data = button_data(&api.0.sends.lock().unwrap()[0], "Approve once");
        api.push_callback(999, &data);
        wait_until(|| {
            api.0
                .answers
                .lock()
                .unwrap()
                .iter()
                .any(|answer| answer.get("text").and_then(Value::as_str) == Some("Unauthorized"))
        })
        .await;
        assert!(api.0.edits.lock().unwrap().is_empty());
        api.push_callback(100, &data);
        let response = pending.await.unwrap();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Approved,
                scope: ApprovalScope::Once,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn expired_callback_is_rejected_after_the_deadline() {
        let api = SharedApi::new();
        let server = mount(api.clone()).await;
        let channel = channel(&server, vec![100]).await;
        let started = Instant::now();
        let response = lazyhand_policy::await_prompt(
            channel.as_ref(),
            approval_req(),
            Duration::from_millis(150),
            None,
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_millis(150) + Duration::from_millis(500),
            "responsive expiry took {:?}",
            started.elapsed()
        );
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Timeout,
                ..
            }
        ));
        wait_until(|| !api.0.sends.lock().unwrap().is_empty()).await;
        wait_until(|| {
            api.0.edits.lock().unwrap().iter().any(|edit| {
                edit.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.contains("Expired"))
                    && cleared(edit)
            })
        })
        .await;
        let data = button_data(&api.0.sends.lock().unwrap()[0], "Deny");
        api.push_callback(100, &data);
        wait_until(|| {
            api.0
                .answers
                .lock()
                .unwrap()
                .iter()
                .any(|answer| answer.get("text").and_then(Value::as_str) == Some("Expired"))
        })
        .await;
    }

    #[tokio::test]
    async fn cancel_edits_the_message_and_clears_buttons() {
        let api = SharedApi::new();
        let server = mount(api.clone()).await;
        let channel = channel(&server, vec![100]).await;
        let req = approval_req();
        let request_id = req.request_id.clone();
        let pending = tokio::spawn({
            let channel = Arc::clone(&channel);
            async move { channel.request(req, Duration::from_secs(2)).await }
        });
        wait_until(|| !api.0.sends.lock().unwrap().is_empty()).await;
        channel
            .finish(
                &request_id,
                lazyhand_policy::PromptEnd::Answered {
                    resolution: "approved",
                    source: None,
                },
            )
            .await;
        wait_until(|| {
            api.0.edits.lock().unwrap().iter().any(|edit| {
                edit.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.contains("Resolved: approved"))
                    && cleared(edit)
            })
        })
        .await;
        let _ = pending.await;
    }

    #[tokio::test]
    async fn losing_prompt_names_the_answering_channel() {
        let api = SharedApi::new();
        let server = mount(api.clone()).await;
        let channel = channel(&server, vec![100]).await;
        let req = approval_req();
        let request_id = req.request_id.clone();
        let pending = tokio::spawn({
            let channel = Arc::clone(&channel);
            async move { channel.request(req, Duration::from_secs(2)).await }
        });
        wait_until(|| !api.0.sends.lock().unwrap().is_empty()).await;
        channel
            .finish(
                &request_id,
                lazyhand_policy::PromptEnd::Answered {
                    resolution: "approved",
                    source: Some("terminal".into()),
                },
            )
            .await;
        wait_until(|| {
            api.0.edits.lock().unwrap().iter().any(|edit| {
                edit.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.contains("Resolved: approved via terminal"))
                    && cleared(edit)
            })
        })
        .await;
        let _ = pending.await;
    }

    #[tokio::test]
    async fn text_prompt_accepts_a_reply_from_an_allowed_chat() {
        let api = SharedApi::new();
        let server = mount(api.clone()).await;
        let channel = channel(&server, vec![100]).await;
        let req = InteractionRequest::new(
            "run-1",
            InteractionPayload::UserInput {
                prompt: "Ship name".into(),
                input: InputSpec {
                    kind: InputKind::Text,
                    options: Vec::new(),
                    default: None,
                    fallback_default: false,
                    secret: false,
                },
            },
            Duration::from_secs(2),
        );
        let pending = tokio::spawn({
            let channel = Arc::clone(&channel);
            async move {
                lazyhand_policy::await_prompt(channel.as_ref(), req, Duration::from_secs(2), None)
                    .await
            }
        });
        wait_until(|| !api.0.sends.lock().unwrap().is_empty()).await;
        let sent = api.0.sends.lock().unwrap()[0].clone();
        assert_eq!(
            sent.pointer("/reply_markup/force_reply")
                .and_then(Value::as_bool),
            Some(true)
        );
        api.push_text(999, "stolen", 70);
        api.push_text(100, "north", 70);
        let response = pending.await.unwrap();
        assert_eq!(
            response,
            InteractionResponse::UserInput {
                status: InputStatus::Answered,
                value: json!("north"),
                source: Some("telegram".into()),
            }
        );
        wait_until(|| !api.0.edits.lock().unwrap().is_empty()).await;
        let edit = api
            .0
            .edits
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or(Value::Null);
        let edited = edit.get("text").and_then(Value::as_str).unwrap_or("");
        assert!(!edited.contains("north"));
        assert!(edited.contains("Resolved: answered"), "{edited}");
    }

    #[tokio::test]
    async fn answer_is_kept_when_the_winning_edit_hangs() {
        let api = SharedApi::hanging_edits();
        let server = mount(api.clone()).await;
        let channel = channel_with_timeout(&server, vec![100], Duration::from_secs(30)).await;
        let started = Instant::now();
        let pending = tokio::spawn({
            let channel = Arc::clone(&channel);
            async move {
                lazyhand_policy::await_prompt(
                    channel.as_ref(),
                    approval_req(),
                    Duration::from_secs(6),
                    None,
                )
                .await
            }
        });
        wait_until(|| !api.0.sends.lock().unwrap().is_empty()).await;
        let data = button_data(&api.0.sends.lock().unwrap()[0], "Approve once");
        api.push_callback(100, &data);
        let response = pending.await.unwrap();
        let elapsed = started.elapsed();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Approved,
                scope: ApprovalScope::Once,
                ..
            }
        ));
        assert_eq!(response.source(), Some("telegram"));
        assert!(
            elapsed < PROMPT_CLEANUP_CAP + Duration::from_secs(3),
            "winning edit held the run for {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn expired_cleanup_is_bounded_when_edits_hang() {
        let api = SharedApi::hanging_edits();
        let server = mount(api.clone()).await;
        let channel = channel_with_timeout(&server, vec![100], Duration::from_secs(30)).await;
        let started = Instant::now();
        let response = lazyhand_policy::await_prompt(
            channel.as_ref(),
            approval_req(),
            Duration::from_millis(150),
            None,
        )
        .await;
        let elapsed = started.elapsed();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Timeout,
                ..
            }
        ));
        assert!(
            elapsed < Duration::from_millis(150) + PROMPT_CLEANUP_CAP + Duration::from_secs(2),
            "expired edit held the run for {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn cancelled_cleanup_is_bounded_when_edits_hang() {
        let api = SharedApi::hanging_edits();
        let server = mount(api.clone()).await;
        let channel = channel_with_timeout(&server, vec![100], Duration::from_secs(30)).await;
        let cancel = tokio_util::sync::CancellationToken::new();
        let pending = tokio::spawn({
            let channel = Arc::clone(&channel);
            let cancel = cancel.clone();
            async move {
                lazyhand_policy::await_prompt(
                    channel.as_ref(),
                    approval_req(),
                    Duration::from_secs(6),
                    Some(&cancel),
                )
                .await
            }
        });
        wait_until(|| !api.0.sends.lock().unwrap().is_empty()).await;
        let started = Instant::now();
        cancel.cancel();
        let response = pending.await.unwrap();
        let elapsed = started.elapsed();
        assert!(matches!(
            response,
            InteractionResponse::Approval {
                outcome: ApprovalOutcome::Unavailable,
                ..
            }
        ));
        assert!(
            elapsed < PROMPT_CLEANUP_CAP + Duration::from_secs(2),
            "cancelled edit held the run for {elapsed:?}"
        );
    }
}
