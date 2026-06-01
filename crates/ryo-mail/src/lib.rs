//! Mail runtime for Ryo's `config mail { ... }` / `mail.send(...)` system.
//!
//! ## Architecture
//!
//! At server startup, `server.rs` evaluates each `config mail [name] { ... }` block,
//! extracts the SMTP settings, and calls [`register`] for each named instance.
//!
//! At request time, `mail.send(msg)` (or `mail.support.send(msg)`) is lowered by the
//! executor to `__mail_send` with the config name as the first argument.
//!
//! ## Sending
//!
//! Emails are sent via [`lettre`]'s async SMTP transport.  The `encryption` field
//! in the smtp block controls which transport variant is used:
//!
//! | `encryption` value | lettre transport |
//! |---|---|
//! | `"tls"` / `"starttls"` (default) | `AsyncSmtpTransport::starttls_relay` |
//! | `"ssl"` | `AsyncSmtpTransport::relay` on port 465 |
//! | `"none"` | `AsyncSmtpTransport::builder_dangerous` (testing only) |
//!
//! ## Transports
//!
//! | `transport` value | behaviour |
//! |---|---|
//! | `"smtp"` (default) | Real SMTP via lettre |
//! | `"memory"` | In-memory store — sent messages available via `mail.sent` |
//! | `"log"` | Logs to stderr, no actual send |
//!
//! ## Incoming Mail
//!
//! `incoming <source> { ... }` blocks within a `config mail` declaration
//! describe how inbound mail is received.  Supported modes:
//!
//! | `mode` | behaviour |
//! |---|---|
//! | `"webhook"` | Registers a synthetic POST route; verifies signature & emits event |
//! | `"imap"` | (future) Poll via IMAP |
//! | `"pop3"` | (future) Poll via POP3 |
//!
//! In tests (`#[test] config mail`), `mail.incoming.<source>.inject(msg)` can
//! simulate an inbound message and fire the configured event.

// The incoming-mail config carries an irreducibly complex handler type.
#![allow(clippy::type_complexity)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use ryo_value::protocol::{MailEncryption, MailTransport};
use ryo_value::value::Value;

// ── Registry ─────────────────────────────────────────────────────────────────

/// SMTP configuration extracted from a `config mail { smtp { ... } }` block.
#[derive(Debug, Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    /// `"tls"` (STARTTLS, default) | `"ssl"` | `"none"` (insecure/testing)
    pub encryption: MailEncryption,
    pub auth: bool,
}

/// Configuration for one incoming mail source.
#[derive(Debug, Clone)]
pub struct IncomingConfig {
    /// Source label (e.g. `"support"`, `"returns"`).
    pub source: String,
    /// Receiving mode: `"webhook"`, `"imap"`, `"pop3"`.
    pub mode: String,
    /// Webhook path (mode=webhook).  Defaults to `/_mail/<source>`.
    pub path: Option<String>,
    /// Shared secret for HMAC-SHA256 signature verification (webhook).
    pub secret: Option<String>,
    /// Header that carries the webhook signature.
    pub signature_header: Option<String>,
    /// Event name to emit when a message arrives.
    /// Defaults to `"InboundMailReceived"`.
    pub emit_event: String,
    /// Optional provider hint (e.g. `"sendgrid"`, `"mailgun"`, `"ses"`).
    pub provider: Option<String>,
    /// Content-type filter (e.g. `"text/plain"`).
    pub filter_content_type: Option<String>,
}

/// Full configuration for one named mail client instance.
#[derive(Debug, Clone)]
pub struct MailClientConfig {
    /// Instance name: `"default"` for unnamed, or e.g. `"billing"`.
    pub name: String,
    pub from_addr: String,
    pub from_name: Option<String>,
    pub reply_to: Option<String>,
    pub smtp: Option<SmtpConfig>,
    /// Transport mode: `"smtp"` (default), `"memory"`, `"log"`.
    pub transport: MailTransport,
    /// Incoming mail sources declared in this config block.
    pub incoming: Vec<IncomingConfig>,
}

static REGISTRY: OnceLock<Arc<Mutex<HashMap<String, MailClientConfig>>>> = OnceLock::new();

fn registry() -> &'static Arc<Mutex<HashMap<String, MailClientConfig>>> {
    REGISTRY.get_or_init(|| Arc::new(Mutex::new(HashMap::new())))
}

// ── Sent log (memory transport) ──────────────────────────────────────────────

/// In-memory store of sent messages for the `"memory"` transport.
/// Each entry is stored as a JSON string to avoid arena lifetime issues.
static SENT_LOG: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();

fn sent_log() -> &'static Arc<Mutex<Vec<String>>> {
    SENT_LOG.get_or_init(|| Arc::new(Mutex::new(Vec::new())))
}

/// Returns all sent messages (memory transport).
pub fn get_sent() -> Vec<Value> {
    sent_log()
        .lock()
        .unwrap()
        .iter()
        .map(|s| json_str_to_value(s))
        .collect()
}

/// Clear the sent log (useful between tests).
pub fn clear_sent() {
    sent_log().lock().unwrap().clear();
}

// ── Incoming inject store ────────────────────────────────────────────────────

/// Messages injected via `mail.incoming.<source>.inject(msg)` for test simulation.
/// Keyed by `"<config_name>/<source>"`.
/// Values are stored as serialized JSON strings to avoid arena lifetime issues —
/// arena-allocated Values become dangling after the request ends.
static INJECTED: OnceLock<Arc<Mutex<HashMap<String, Vec<String>>>>> = OnceLock::new();

fn injected_store() -> &'static Arc<Mutex<HashMap<String, Vec<String>>>> {
    INJECTED.get_or_init(|| Arc::new(Mutex::new(HashMap::new())))
}

/// Push an injected inbound message for a given source.
/// The value is serialized to JSON for safe cross-request storage.
pub fn inject_incoming(config_name: &str, source: &str, msg: Value) {
    let key = format!("{}/{}", config_name, source);
    let json = value_to_json_string(&msg);
    injected_store()
        .lock()
        .unwrap()
        .entry(key)
        .or_default()
        .push(json);
}

/// Fetch all injected messages for a given source (drains the queue).
/// Deserializes JSON strings back into Values.
pub fn fetch_incoming(config_name: &str, source: &str) -> Vec<Value> {
    let key = format!("{}/{}", config_name, source);
    let jsons = injected_store()
        .lock()
        .unwrap()
        .remove(&key)
        .unwrap_or_default();
    jsons.into_iter().map(|s| json_str_to_value(&s)).collect()
}

/// Convert a ryo Value to a serde_json::Value for safe serialization.
fn value_to_json(val: &Value) -> serde_json::Value {
    if val.is_null() {
        serde_json::Value::Null
    } else if let Some(b) = val.as_bool() {
        serde_json::Value::Bool(b)
    } else if let Some(n) = val.as_number() {
        serde_json::json!(n)
    } else if let Some(s) = val.as_str_val() {
        serde_json::Value::String(s.to_string())
    } else if let Some(list) = val.as_list() {
        serde_json::Value::Array(list.iter().map(value_to_json).collect())
    } else if let Some(map) = val.as_map() {
        let obj: serde_json::Map<String, serde_json::Value> = map
            .iter()
            .map(|(k, v)| (map_key_to_string(k), value_to_json(v)))
            .collect();
        serde_json::Value::Object(obj)
    } else {
        serde_json::Value::String(val.stringify())
    }
}

fn map_key_to_string(key: &Value) -> String {
    key.as_str_val()
        .map(str::to_owned)
        .unwrap_or_else(|| key.stringify())
}

fn map_key_to_arc(key: &Value) -> Arc<str> {
    Arc::from(map_key_to_string(key))
}

/// Serialize a ryo Value to a JSON string for cross-request storage.
fn value_to_json_string(val: &Value) -> String {
    serde_json::to_string(&value_to_json(val)).unwrap_or_else(|_| val.stringify())
}

/// Convert a JSON string back to a ryo Value.
fn json_str_to_value(s: &str) -> Value {
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(j) => serde_json_to_value(&j),
        Err(_) => Value::str(s),
    }
}

fn serde_json_to_value(j: &serde_json::Value) -> Value {
    match j {
        serde_json::Value::Null => Value::null(),
        serde_json::Value::Bool(b) => Value::bool_(*b),
        serde_json::Value::Number(n) => Value::number(n.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(s) => Value::str(s.as_str()),
        serde_json::Value::Array(a) => Value::list(a.iter().map(serde_json_to_value).collect()),
        serde_json::Value::Object(o) => {
            let mut map = ryo_value::value::RyoMap::new();
            for (k, v) in o {
                map.insert(k.as_str().into(), serde_json_to_value(v));
            }
            Value::map(map)
        }
    }
}

/// Get all incoming configs across all registered mail configs.
pub fn all_incoming_configs() -> Vec<(String, IncomingConfig)> {
    let reg = registry().lock().unwrap();
    let mut result = Vec::new();
    for (config_name, cfg) in reg.iter() {
        for inc in &cfg.incoming {
            result.push((config_name.clone(), inc.clone()));
        }
    }
    result
}

/// Register a mail client config. Called during server startup for each
/// `config mail [name] { ... }` declaration.
pub fn register(config: MailClientConfig) {
    registry()
        .lock()
        .unwrap()
        .insert(config.name.clone(), config);
}

/// Retrieve a registered mail client by name.
pub fn get(name: &str) -> Option<MailClientConfig> {
    registry().lock().unwrap().get(name).cloned()
}

/// Returns `true` if at least one mail config has been registered.
pub fn is_configured() -> bool {
    !registry().lock().unwrap().is_empty()
}

/// Returns the list of registered config names (e.g. `["default", "billing"]`).
pub fn registered_names() -> Vec<String> {
    registry().lock().unwrap().keys().cloned().collect()
}

/// Reset the entire mail subsystem (between test runs / server restarts).
pub fn clear_all() {
    registry().lock().unwrap().clear();
    sent_log().lock().unwrap().clear();
    injected_store().lock().unwrap().clear();
}

// ── Dispatch ──────────────────────────────────────────────────────────────────

/// Main dispatch for `__mail_*` prefixed builtins.
///
/// `args`:
/// - `__mail_send`    → `[config_name: str, message: map]`
/// - `__mail_enqueue` → `[config_name: str, message: map]`
/// - `__mail_sent`    → `[]` — returns the memory-transport sent log
/// - `__mail_clear_sent` → `[]` — clears the sent log
/// - `__mail_inject`  → `[config_name: str, source: str, message: map]`
/// - `__mail_fetch`   → `[config_name: str, source: str]`
pub async fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        "__mail_send" => Some(do_send(args).await),
        "__mail_enqueue" => Some(do_send(args).await),
        "__mail_sent" => Some(Ok(Value::list(get_sent()))),
        "__mail_clear_sent" => {
            clear_sent();
            Some(Ok(Value::null()))
        }
        "__mail_inject" => Some(do_inject(args)),
        "__mail_fetch" => Some(do_fetch(args)),
        _ => None,
    }
}

// ── Inject / Fetch helpers ────────────────────────────────────────────────────

fn do_inject(args: &[Value]) -> Result<Value, String> {
    let config_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "default".to_string());
    let source = args
        .get(1)
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .ok_or_else(|| "mail.incoming.<source>.inject(): source name required".to_string())?;
    let msg = args.get(2).cloned().unwrap_or_else(Value::null);
    inject_incoming(&config_name, &source, msg);
    Ok(Value::null())
}

fn do_fetch(args: &[Value]) -> Result<Value, String> {
    let config_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "default".to_string());
    let source = args
        .get(1)
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .ok_or_else(|| "mail.incoming.<source>.fetch(): source name required".to_string())?;
    let messages = fetch_incoming(&config_name, &source);
    Ok(Value::list(messages))
}

// ── Sending ───────────────────────────────────────────────────────────────────

async fn do_send(args: &[Value]) -> Result<Value, String> {
    // args[0] = config name ("default", "billing", …)
    let config_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "default".to_string());

    // args[1] = message map
    let msg_val = args.get(1).cloned().unwrap_or_else(Value::null);

    let msg_map = msg_val
        .as_map()
        .ok_or_else(|| "mail.send(): message must be an object".to_string())?;

    let config = get(&config_name).ok_or_else(|| {
        format!(
            "mail.send(): no mail config named '{}'. \
             Add `config mail {{ smtp {{ host: \"...\" }} }}` to configure mail.",
            config_name
        )
    })?;

    // ── Memory transport: store in sent log, no actual send ──────────────────
    if config.transport == MailTransport::Memory {
        let mut record: HashMap<Arc<str>, Value> = HashMap::new();
        record.insert(Arc::from("config"), Value::str(&config_name));
        record.insert(Arc::from("from"), Value::str(&config.from_addr));
        // Copy all message fields into the record
        for (k, v) in msg_map.iter() {
            record.insert(map_key_to_arc(k), v.clone());
        }
        let json = value_to_json_string(&Value::map(record));
        sent_log().lock().unwrap().push(json);
        return Ok(Value::null());
    }

    // ── Log transport: log to stderr, no actual send ─────────────────────────
    if config.transport == MailTransport::Log {
        let to = msg_map
            .get("to")
            .and_then(|v| v.as_str_val())
            .unwrap_or_default();
        let subject = msg_map
            .get("subject")
            .and_then(|v| v.as_str_val())
            .unwrap_or_default();
        eprintln!(
            "[mail:log] config={} from={} to={} subject={}",
            config_name, config.from_addr, to, subject
        );
        return Ok(Value::null());
    }

    // ── SMTP transport ───────────────────────────────────────────────────────
    use lettre::{
        AsyncSmtpTransport, AsyncTransport, Tokio1Executor,
        message::{Mailbox, Message, MultiPart, SinglePart, header::ContentType},
        transport::smtp::authentication::Credentials,
    };

    let smtp = config.smtp.as_ref().ok_or_else(|| {
        format!(
            "mail config '{}' has no smtp block. \
             Add `smtp {{ host: \"...\", port: 587 }}` inside your config mail block.",
            config_name
        )
    })?;

    // ── Build the message ────────────────────────────────────────────────────

    let get_str = |key: &str| -> Option<String> {
        msg_map
            .get(key)
            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
    };

    // From
    let from_name = config.from_name.as_deref().unwrap_or("");
    let from_addr = config.from_addr.clone();
    let from_mailbox: Mailbox = if from_name.is_empty() {
        from_addr
            .parse()
            .map_err(|e| format!("mail: invalid 'from' address '{}': {}", from_addr, e))?
    } else {
        format!("{} <{}>", from_name, from_addr)
            .parse()
            .map_err(|e| format!("mail: invalid 'from' address: {}", e))?
    };

    // To (str or [str])
    let to_val = msg_map.get("to").cloned().unwrap_or_else(Value::null);
    let to_addrs: Vec<String> = if let Some(s) = to_val.as_str_val() {
        vec![s.to_string()]
    } else if let Some(list) = to_val.as_list() {
        list.iter()
            .filter_map(|v| v.as_str_val().map(|s| s.to_string()))
            .collect()
    } else {
        return Err("mail.send(): 'to' must be a string or array of strings".into());
    };

    if to_addrs.is_empty() {
        return Err("mail.send(): 'to' is required".into());
    }

    let subject = get_str("subject").unwrap_or_default();

    let mut builder = Message::builder().from(from_mailbox).subject(subject);

    for to in &to_addrs {
        let mbox: Mailbox = to
            .parse()
            .map_err(|e| format!("mail: invalid 'to' address '{}': {}", to, e))?;
        builder = builder.to(mbox);
    }

    // Optional reply_to
    let reply_to = get_str("reply_to").or_else(|| config.reply_to.clone());
    if let Some(rt) = reply_to
        && let Ok(mbox) = rt.parse::<Mailbox>() {
            builder = builder.reply_to(mbox);
        }

    // CC
    if let Some(cc_val) = msg_map.get("cc") {
        let cc_addrs: Vec<String> = if let Some(s) = cc_val.as_str_val() {
            vec![s.to_string()]
        } else if let Some(list) = cc_val.as_list() {
            list.iter()
                .filter_map(|v| v.as_str_val().map(|s| s.to_string()))
                .collect()
        } else {
            vec![]
        };
        for cc in &cc_addrs {
            if let Ok(mbox) = cc.parse::<Mailbox>() {
                builder = builder.cc(mbox);
            }
        }
    }

    // BCC
    if let Some(bcc_val) = msg_map.get("bcc") {
        let bcc_addrs: Vec<String> = if let Some(s) = bcc_val.as_str_val() {
            vec![s.to_string()]
        } else if let Some(list) = bcc_val.as_list() {
            list.iter()
                .filter_map(|v| v.as_str_val().map(|s| s.to_string()))
                .collect()
        } else {
            vec![]
        };
        for bcc in &bcc_addrs {
            if let Ok(mbox) = bcc.parse::<Mailbox>() {
                builder = builder.bcc(mbox);
            }
        }
    }

    // Body: text and/or HTML
    // `html` accepts: plain str, Value::Html (html { } blocks, fn calls returning html)
    let text_body = get_str("text");
    let html_body = msg_map.get("html").and_then(|v| {
        // Html-typed value (html { } block or fn returning html) → use raw html string
        if let Some(s) = v.as_html() {
            return Some(s.to_string());
        }
        // Plain string → treat as literal HTML
        v.as_str_val().map(|s| s.to_string())
    });

    let email = match (text_body, html_body) {
        (Some(text), Some(html)) => builder
            .multipart(
                MultiPart::alternative()
                    .singlepart(SinglePart::plain(text))
                    .singlepart(SinglePart::html(html)),
            )
            .map_err(|e| format!("mail: failed to build message: {}", e))?,
        (Some(text), None) => builder
            .body(text)
            .map_err(|e| format!("mail: failed to build message: {}", e))?,
        (None, Some(html)) => builder
            .header(ContentType::TEXT_HTML)
            .body(html)
            .map_err(|e| format!("mail: failed to build message: {}", e))?,
        (None, None) => {
            return Err("mail.send(): 'text' or 'html' body is required".into());
        }
    };

    // ── Build SMTP transport ─────────────────────────────────────────────────

    let host = smtp.host.clone();
    let port = smtp.port;
    let creds = if smtp.auth {
        smtp.username
            .as_ref()
            .zip(smtp.password.as_ref())
            .map(|(u, p)| Credentials::new(u.clone(), p.clone()))
    } else {
        None
    };

    macro_rules! apply_creds {
        ($builder:expr) => {{
            let b = $builder;
            if let Some(c) = creds {
                b.credentials(c)
            } else {
                b
            }
        }};
    }

    let transport: AsyncSmtpTransport<Tokio1Executor> = match smtp.encryption {
        MailEncryption::Ssl => {
            let builder = AsyncSmtpTransport::<Tokio1Executor>::relay(&host)
                .map_err(|e| format!("mail: SMTP relay error for '{}': {}", host, e))?
                .port(port);
            apply_creds!(builder).build()
        }
        MailEncryption::None_ => {
            let builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&host).port(port);
            apply_creds!(builder).build()
        }
        // Tls (STARTTLS) — default
        MailEncryption::Tls => {
            let builder = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host)
                .map_err(|e| format!("mail: SMTP relay error for '{}': {}", host, e))?
                .port(port);
            apply_creds!(builder).build()
        }
    };

    transport
        .send(email)
        .await
        .map_err(|e| format!("mail.send(): SMTP error: {}", e))?;

    Ok(Value::null())
}

// ── Helper: extract MailClientConfig from config body entries ────────────────

/// Attempt to extract a `MailClientConfig` from a flat list of parsed
/// `ConfigEntry` values.  Called by `server.rs` at startup.
pub fn extract_config(
    name: &str,
    entries: &[ryo_compiler::ast::ConfigEntry],
    eval_str: &impl Fn(&ryo_compiler::ast::Expr) -> Option<String>,
    eval_num: &impl Fn(&ryo_compiler::ast::Expr) -> Option<f64>,
    eval_bool: &impl Fn(&ryo_compiler::ast::Expr) -> Option<bool>,
) -> MailClientConfig {
    use ryo_compiler::ast::ConfigEntry;

    let mut from_addr = String::new();
    let mut from_name: Option<String> = None;
    let mut reply_to: Option<String> = None;
    let mut smtp: Option<SmtpConfig> = None;
    let mut transport = MailTransport::Smtp;
    let mut incoming: Vec<IncomingConfig> = Vec::new();

    for entry in entries {
        match entry {
            ConfigEntry::Field { key, value } => match key.as_str() {
                "from" => from_addr = eval_str(value).unwrap_or_default(),
                "from_name" => from_name = eval_str(value),
                "reply_to" => reply_to = eval_str(value),
                "transport" => {
                    transport = eval_str(value)
                        .and_then(|s| MailTransport::parse(&s))
                        .unwrap_or_default()
                }
                _ => {}
            },
            ConfigEntry::Block {
                name: block_name,
                label: None,
                entries: sub,
            } if block_name == "smtp" => {
                smtp = Some(extract_smtp(sub, eval_str, eval_num, eval_bool));
            }
            // incoming <source> { mode: "webhook", ... }
            ConfigEntry::Block {
                name: block_name,
                label: Some(source_label),
                entries: sub,
            } if block_name == "incoming" => {
                incoming.push(extract_incoming(source_label, sub, eval_str));
            }
            _ => {}
        }
    }

    MailClientConfig {
        name: name.to_string(),
        from_addr,
        from_name,
        reply_to,
        smtp,
        transport,
        incoming,
    }
}

fn extract_smtp(
    entries: &[ryo_compiler::ast::ConfigEntry],
    eval_str: &impl Fn(&ryo_compiler::ast::Expr) -> Option<String>,
    eval_num: &impl Fn(&ryo_compiler::ast::Expr) -> Option<f64>,
    eval_bool: &impl Fn(&ryo_compiler::ast::Expr) -> Option<bool>,
) -> SmtpConfig {
    use ryo_compiler::ast::ConfigEntry;

    let mut host = String::new();
    let mut port: u16 = 587;
    let mut username: Option<String> = None;
    let mut password: Option<String> = None;
    let mut encryption = MailEncryption::Tls;
    let mut auth = true;

    for entry in entries {
        if let ConfigEntry::Field { key, value } = entry {
            match key.as_str() {
                "host" => host = eval_str(value).unwrap_or_default(),
                "port" => port = eval_num(value).map(|n| n as u16).unwrap_or(587),
                "username" => username = eval_str(value),
                "password" => password = eval_str(value),
                "encryption" => {
                    encryption = eval_str(value)
                        .and_then(|s| MailEncryption::parse(&s))
                        .unwrap_or_default()
                }
                "auth" => auth = eval_bool(value).unwrap_or(true),
                _ => {}
            }
        }
    }

    SmtpConfig {
        host,
        port,
        username,
        password,
        encryption,
        auth,
    }
}

fn extract_incoming(
    source: &str,
    entries: &[ryo_compiler::ast::ConfigEntry],
    eval_str: &impl Fn(&ryo_compiler::ast::Expr) -> Option<String>,
) -> IncomingConfig {
    use ryo_compiler::ast::ConfigEntry;

    let mut mode = "webhook".to_string();
    let mut path: Option<String> = None;
    let mut secret: Option<String> = None;
    let mut signature_header: Option<String> = None;
    let mut emit_event = "InboundMailReceived".to_string();
    let mut provider: Option<String> = None;
    let mut filter_content_type: Option<String> = None;

    for entry in entries {
        if let ConfigEntry::Field { key, value } = entry {
            match key.as_str() {
                "mode" => mode = eval_str(value).unwrap_or_else(|| "webhook".into()),
                "path" => path = eval_str(value),
                "secret" => secret = eval_str(value),
                "signature_header" => signature_header = eval_str(value),
                "emit" => {
                    emit_event = eval_str(value).unwrap_or_else(|| "InboundMailReceived".into())
                }
                "provider" => provider = eval_str(value),
                "filter_content_type" => filter_content_type = eval_str(value),
                _ => {}
            }
        }
    }

    IncomingConfig {
        source: source.to_string(),
        mode,
        path,
        secret,
        signature_header,
        emit_event,
        provider,
        filter_content_type,
    }
}
