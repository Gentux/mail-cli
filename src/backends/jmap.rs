use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::Agent;

use crate::{
    Config, EmailAddress, Error, FlagAction, FlagFailure, FlagResult, Mail, MailBackend,
    MailSummary, Mailbox, ReadMode, Result, SearchQuery,
};

const CAP_CORE: &str = "urn:ietf:params:jmap:core";
const CAP_MAIL: &str = "urn:ietf:params:jmap:mail";

const SUMMARY_PROPERTIES: &[&str] = &[
    "id",
    "threadId",
    "mailboxIds",
    "subject",
    "from",
    "receivedAt",
    "keywords",
    "preview",
];

const READ_META_PROPERTIES: &[&str] = &[
    "id",
    "threadId",
    "mailboxIds",
    "subject",
    "from",
    "to",
    "cc",
    "receivedAt",
    "keywords",
];

pub struct JmapClient {
    config: Config,
    agent: Agent,
    session: RefCell<Option<Session>>,
}

#[derive(Debug, Clone)]
struct Session {
    api_url: String,
    download_url: String,
    account_id: String,
    max_objects_in_set: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionResponse {
    api_url: String,
    download_url: String,
    primary_accounts: HashMap<String, String>,
    #[serde(default)]
    capabilities: HashMap<String, Value>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct JmapRequest {
    using: Vec<&'static str>,
    method_calls: Vec<(String, Value, String)>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapResponse {
    method_responses: Vec<(String, Value, String)>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JmapMethodError {
    #[serde(rename = "type")]
    error_type: String,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MailboxGetResponse {
    list: Vec<WireMailbox>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireMailbox {
    id: String,
    name: String,
    role: Option<String>,
    unread_emails: u64,
    total_emails: u64,
}

#[derive(Debug, Deserialize)]
struct EmailQueryResponse {
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmailGetSummaryResponse {
    list: Vec<WireEmailSummary>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmailGetReadResponse {
    list: Vec<WireEmailRead>,
    #[serde(default)]
    not_found: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAddress {
    name: Option<String>,
    email: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireEmailSummary {
    id: String,
    thread_id: String,
    #[serde(default)]
    mailbox_ids: HashMap<String, bool>,
    subject: Option<String>,
    #[serde(default)]
    from: Option<Vec<WireAddress>>,
    received_at: String,
    #[serde(default)]
    keywords: HashMap<String, bool>,
    preview: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireBodyPart {
    part_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireBodyValue {
    value: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireEmailRead {
    id: String,
    thread_id: String,
    #[serde(default)]
    mailbox_ids: HashMap<String, bool>,
    subject: Option<String>,
    #[serde(default)]
    from: Option<Vec<WireAddress>>,
    #[serde(default)]
    to: Option<Vec<WireAddress>>,
    #[serde(default)]
    cc: Option<Vec<WireAddress>>,
    received_at: String,
    #[serde(default)]
    keywords: HashMap<String, bool>,
    #[serde(default)]
    text_body: Vec<WireBodyPart>,
    #[serde(default)]
    html_body: Vec<WireBodyPart>,
    #[serde(default)]
    body_values: HashMap<String, WireBodyValue>,
    blob_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmailSetResponse {
    #[serde(default)]
    updated: Option<HashMap<String, Option<Value>>>,
    #[serde(default)]
    not_updated: Option<HashMap<String, SetError>>,
}

#[derive(Debug, Deserialize)]
struct SetError {
    #[serde(rename = "type")]
    error_type: String,
    description: Option<String>,
}

impl JmapClient {
    pub fn new(config: Config) -> Self {
        let agent =
            Agent::new_with_config(Agent::config_builder().http_status_as_error(false).build());
        Self {
            config,
            agent,
            session: RefCell::new(None),
        }
    }

    fn auth_header(&self) -> String {
        format!("Bearer {}", self.config.token)
    }

    fn session(&self) -> Result<Session> {
        if let Some(session) = self.session.borrow().clone() {
            return Ok(session);
        }

        let response = self
            .agent
            .get(&self.config.url)
            .header("Authorization", &self.auth_header())
            .call()
            .map_err(|err| Error::Api(format!("failed to fetch JMAP session: {err}")))?;

        check_status(response.status().as_u16(), "JMAP session")?;

        let raw: SessionResponse = response
            .into_body()
            .read_json()
            .map_err(|err| Error::Api(format!("invalid JMAP session response: {err}")))?;

        let account_id = raw.primary_accounts.get(CAP_MAIL).cloned().ok_or_else(|| {
            Error::Api("JMAP session does not expose a primary mail account".to_string())
        })?;

        let max_objects_in_set = raw
            .capabilities
            .get(CAP_CORE)
            .and_then(|cap| cap.get("maxObjectsInSet"))
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n > 0);

        let session = Session {
            api_url: raw.api_url,
            download_url: raw.download_url,
            account_id,
            max_objects_in_set,
        };
        *self.session.borrow_mut() = Some(session.clone());
        Ok(session)
    }

    fn call(
        &self,
        session: &Session,
        method_calls: Vec<(String, Value, String)>,
    ) -> Result<JmapResponse> {
        let request = JmapRequest {
            using: vec![CAP_CORE, CAP_MAIL],
            method_calls,
        };

        let response = self
            .agent
            .post(&session.api_url)
            .header("Authorization", &self.auth_header())
            .send_json(&request)
            .map_err(|err| Error::Api(format!("JMAP request failed: {err}")))?;

        check_status(response.status().as_u16(), "JMAP API")?;

        let parsed: JmapResponse = response
            .into_body()
            .read_json()
            .map_err(|err| Error::Api(format!("invalid JMAP API response: {err}")))?;

        Ok(parsed)
    }

    fn resolve_mailbox_id(&self, target: &str) -> Result<String> {
        let mailboxes = self.mailboxes()?;

        if let Some(mb) = mailboxes.iter().find(|mb| mb.id == target) {
            return Ok(mb.id.clone());
        }
        if let Some(mb) = mailboxes.iter().find(|mb| {
            mb.role
                .as_deref()
                .is_some_and(|role| role.eq_ignore_ascii_case(target))
        }) {
            return Ok(mb.id.clone());
        }
        if let Some(mb) = mailboxes
            .iter()
            .find(|mb| mb.name.eq_ignore_ascii_case(target))
        {
            return Ok(mb.id.clone());
        }

        Err(Error::NotFound(format!("mailbox not found: {target}")))
    }

    fn query_emails(&self, filter: Value, limit: usize) -> Result<Vec<MailSummary>> {
        let session = self.session()?;
        let method_calls = vec![
            (
                "Email/query".to_string(),
                json!({
                    "accountId": session.account_id,
                    "filter": filter,
                    "sort": [{ "property": "receivedAt", "isAscending": false }],
                    "limit": limit,
                }),
                "q0".to_string(),
            ),
            (
                "Email/get".to_string(),
                json!({
                    "accountId": session.account_id,
                    "#ids": {
                        "resultOf": "q0",
                        "name": "Email/query",
                        "path": "/ids",
                    },
                    "properties": SUMMARY_PROPERTIES,
                }),
                "g0".to_string(),
            ),
        ];

        let response = self.call(&session, method_calls)?;
        let query_value = take_method_response(&response.method_responses, "q0", "Email/query")?;
        let get_value = take_method_response(&response.method_responses, "g0", "Email/get")?;

        let query_res: EmailQueryResponse = serde_json::from_value(query_value)
            .map_err(|err| Error::Api(format!("invalid Email/query response: {err}")))?;
        let get_res: EmailGetSummaryResponse = serde_json::from_value(get_value)
            .map_err(|err| Error::Api(format!("invalid Email/get response: {err}")))?;

        // Email/get does not guarantee preserving the sort order of Email/query IDs.
        let mut by_id: HashMap<String, MailSummary> = get_res
            .list
            .into_iter()
            .map(|wire| {
                let summary = map_summary(wire);
                (summary.id.clone(), summary)
            })
            .collect();

        Ok(query_res
            .ids
            .into_iter()
            .filter_map(|id| by_id.remove(&id))
            .collect())
    }

    fn download_raw(&self, session: &Session, blob_id: &str, id: &str) -> Result<String> {
        let filename = format!("{id}.eml");
        let url = expand_download_url(
            &session.download_url,
            &session.account_id,
            blob_id,
            "message/rfc822",
            &filename,
        );

        let response = self
            .agent
            .get(&url)
            .header("Authorization", &self.auth_header())
            .call()
            .map_err(|err| Error::Api(format!("failed to download raw message: {err}")))?;

        check_status(response.status().as_u16(), "JMAP blob download")?;

        let bytes = response
            .into_body()
            .read_to_vec()
            .map_err(|err| Error::Api(format!("failed to read raw message body: {err}")))?;

        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

impl MailBackend for JmapClient {
    fn mailboxes(&self) -> Result<Vec<Mailbox>> {
        let session = self.session()?;
        let response = self.call(
            &session,
            vec![(
                "Mailbox/get".to_string(),
                json!({
                    "accountId": session.account_id,
                    "properties": ["id", "name", "role", "unreadEmails", "totalEmails"],
                }),
                "m0".to_string(),
            )],
        )?;

        let value = take_method_response(&response.method_responses, "m0", "Mailbox/get")?;
        let parsed: MailboxGetResponse = serde_json::from_value(value)
            .map_err(|err| Error::Api(format!("invalid Mailbox/get response: {err}")))?;

        Ok(parsed
            .list
            .into_iter()
            .map(|mb| Mailbox {
                id: mb.id,
                name: mb.name,
                role: mb.role,
                unread: mb.unread_emails,
                total: mb.total_emails,
            })
            .collect())
    }

    fn list(&self, mailbox: Option<&str>, limit: usize, unread: bool) -> Result<Vec<MailSummary>> {
        let mut filter = serde_json::Map::new();
        if let Some(mb) = mailbox {
            let mailbox_id = self.resolve_mailbox_id(mb)?;
            filter.insert("inMailbox".to_string(), Value::String(mailbox_id));
        }
        if unread {
            filter.insert("notKeyword".to_string(), Value::String("$seen".to_string()));
        }
        self.query_emails(Value::Object(filter), limit)
    }

    fn read(&self, id: &str, mode: ReadMode) -> Result<Mail> {
        let session = self.session()?;
        let mut properties: Vec<&str> = READ_META_PROPERTIES.to_vec();
        let mut args = serde_json::Map::new();
        args.insert(
            "accountId".to_string(),
            Value::String(session.account_id.clone()),
        );
        args.insert("ids".to_string(), json!([id]));

        match mode {
            ReadMode::Text => {
                properties.push("textBody");
                properties.push("bodyValues");
                args.insert("fetchTextBodyValues".to_string(), Value::Bool(true));
            }
            ReadMode::Html => {
                properties.push("htmlBody");
                properties.push("bodyValues");
                args.insert("fetchHTMLBodyValues".to_string(), Value::Bool(true));
            }
            ReadMode::Raw => {
                properties.push("blobId");
            }
        }
        args.insert("properties".to_string(), json!(properties));

        let response = self.call(
            &session,
            vec![(
                "Email/get".to_string(),
                Value::Object(args),
                "r0".to_string(),
            )],
        )?;
        let value = take_method_response(&response.method_responses, "r0", "Email/get")?;
        let parsed: EmailGetReadResponse = serde_json::from_value(value)
            .map_err(|err| Error::Api(format!("invalid Email/get response: {err}")))?;

        if parsed.not_found.iter().any(|missing| missing == id) {
            return Err(Error::NotFound(format!("email not found: {id}")));
        }

        let wire = parsed
            .list
            .into_iter()
            .next()
            .ok_or_else(|| Error::NotFound(format!("email not found: {id}")))?;

        let (body_text, body_html, raw) = match mode {
            ReadMode::Text => (
                extract_body_parts(&wire.text_body, &wire.body_values),
                None,
                None,
            ),
            ReadMode::Html => (
                None,
                extract_body_parts(&wire.html_body, &wire.body_values),
                None,
            ),
            ReadMode::Raw => {
                let blob_id = wire.blob_id.as_deref().ok_or_else(|| {
                    Error::Api(format!("email {id} is missing blobId for raw download"))
                })?;
                let content = self.download_raw(&session, blob_id, &wire.id)?;
                (None, None, Some(content))
            }
        };

        Ok(Mail {
            id: wire.id,
            thread_id: wire.thread_id,
            mailbox_ids: active_keys(wire.mailbox_ids),
            subject: wire.subject.unwrap_or_default(),
            from: map_addresses(wire.from),
            to: map_addresses(wire.to),
            cc: map_addresses(wire.cc),
            received_at: wire.received_at,
            keywords: active_keys(wire.keywords),
            body_text,
            body_html,
            raw,
        })
    }

    fn search(&self, query: &SearchQuery) -> Result<Vec<MailSummary>> {
        let mut filter = serde_json::Map::new();
        // Pass filter strings verbatim per RFC 8621 substring semantics.
        if let Some(text) = &query.text {
            filter.insert("text".to_string(), Value::String(text.clone()));
        }
        if let Some(sender) = &query.sender {
            filter.insert("from".to_string(), Value::String(sender.clone()));
        }
        if let Some(subject) = &query.subject {
            filter.insert("subject".to_string(), Value::String(subject.clone()));
        }
        if let Some(mb) = &query.mailbox {
            let mailbox_id = self.resolve_mailbox_id(mb)?;
            filter.insert("inMailbox".to_string(), Value::String(mailbox_id));
        }
        if query.unread {
            filter.insert("notKeyword".to_string(), Value::String("$seen".to_string()));
        }
        self.query_emails(Value::Object(filter), query.limit)
    }

    fn flag(&self, action: &FlagAction, ids: &[String]) -> Result<FlagResult> {
        if ids.is_empty() {
            return Ok(FlagResult {
                updated: Vec::new(),
                failed: Vec::new(),
            });
        }

        let (keyword, enabled) = resolve_keyword_patch(action)?;
        let patch_key = format!("keywords/{keyword}");
        let patch_value = if enabled {
            Value::Bool(true)
        } else {
            Value::Null
        };

        let session = self.session()?;
        let chunk_size = session.max_objects_in_set.unwrap_or(ids.len());
        let mut updated = Vec::new();
        let mut failed = Vec::new();

        for chunk in ids.chunks(chunk_size) {
            let mut updates = BTreeMap::new();
            for id in chunk {
                let mut patch = serde_json::Map::new();
                patch.insert(patch_key.clone(), patch_value.clone());
                updates.insert(id.clone(), Value::Object(patch));
            }

            let response = self.call(
                &session,
                vec![(
                    "Email/set".to_string(),
                    json!({
                        "accountId": session.account_id,
                        "update": updates,
                    }),
                    "s0".to_string(),
                )],
            )?;

            let value = take_method_response(&response.method_responses, "s0", "Email/set")?;
            let parsed: EmailSetResponse = serde_json::from_value(value)
                .map_err(|err| Error::Api(format!("invalid Email/set response: {err}")))?;

            let updated_map = parsed.updated.unwrap_or_default();
            let not_updated_map = parsed.not_updated.unwrap_or_default();

            for id in chunk {
                if updated_map.contains_key(id) {
                    updated.push(id.clone());
                } else if let Some(err) = not_updated_map.get(id) {
                    failed.push(FlagFailure {
                        id: id.clone(),
                        error: err
                            .description
                            .clone()
                            .unwrap_or_else(|| err.error_type.clone()),
                    });
                }
            }
        }

        Ok(FlagResult { updated, failed })
    }
}

fn check_status(status: u16, context: &str) -> Result<()> {
    match status {
        200..=299 => Ok(()),
        401 | 403 => Err(Error::Auth(format!(
            "{context} authentication failed (HTTP {status})"
        ))),
        404 => Err(Error::NotFound(format!(
            "{context} resource not found (HTTP 404)"
        ))),
        _ => Err(Error::Api(format!("{context} returned HTTP {status}"))),
    }
}

fn take_method_response(
    responses: &[(String, Value, String)],
    call_id: &str,
    expected_method: &str,
) -> Result<Value> {
    let (name, args, _) = responses
        .iter()
        .find(|(_, _, id)| id == call_id)
        .ok_or_else(|| Error::Api(format!("missing JMAP response for call `{call_id}`")))?;

    if name == "error" {
        let err: JmapMethodError =
            serde_json::from_value(args.clone()).unwrap_or(JmapMethodError {
                error_type: "unknown".to_string(),
                description: None,
            });
        let detail = err.description.unwrap_or(err.error_type);
        return Err(Error::Api(format!(
            "JMAP {expected_method} failed: {detail}"
        )));
    }

    if name != expected_method {
        return Err(Error::Api(format!(
            "unexpected JMAP method response `{name}` for `{expected_method}`"
        )));
    }

    Ok(args.clone())
}

fn resolve_keyword_patch(action: &FlagAction) -> Result<(String, bool)> {
    let raw = action.flag.trim();
    if raw.is_empty() || raw.chars().any(char::is_whitespace) {
        return Err(Error::Usage(format!(
            "invalid flag name: `{}`",
            action.flag
        )));
    }

    let lower = raw.to_ascii_lowercase();
    let (keyword, enabled) = match lower.as_str() {
        "read" => ("$seen".to_string(), !action.remove),
        "unread" => ("$seen".to_string(), action.remove),
        "flagged" | "star" => ("$flagged".to_string(), !action.remove),
        "answered" => ("$answered".to_string(), !action.remove),
        "draft" => ("$draft".to_string(), !action.remove),
        "forwarded" => ("$forwarded".to_string(), !action.remove),
        _ => (lower, !action.remove),
    };

    Ok((keyword, enabled))
}

fn active_keys(map: HashMap<String, bool>) -> Vec<String> {
    let mut keys: Vec<String> = map
        .into_iter()
        .filter_map(|(k, v)| v.then_some(k))
        .collect();
    keys.sort();
    keys
}

fn map_addresses(addrs: Option<Vec<WireAddress>>) -> Vec<EmailAddress> {
    addrs
        .unwrap_or_default()
        .into_iter()
        .map(|a| EmailAddress {
            name: a.name,
            email: a.email.unwrap_or_default(),
        })
        .collect()
}

fn map_summary(wire: WireEmailSummary) -> MailSummary {
    MailSummary {
        id: wire.id,
        thread_id: wire.thread_id,
        mailbox_ids: active_keys(wire.mailbox_ids),
        subject: wire.subject.unwrap_or_default(),
        from: map_addresses(wire.from),
        received_at: wire.received_at,
        keywords: active_keys(wire.keywords),
        preview: wire.preview.unwrap_or_default(),
    }
}

fn extract_body_parts(
    parts: &[WireBodyPart],
    values: &HashMap<String, WireBodyValue>,
) -> Option<String> {
    let chunks: Vec<&str> = parts
        .iter()
        .filter_map(|p| p.part_id.as_deref())
        .filter_map(|id| values.get(id))
        .map(|v| v.value.as_str())
        .collect();

    if chunks.is_empty() {
        None
    } else {
        Some(chunks.join("\n"))
    }
}

fn expand_download_url(
    template: &str,
    account_id: &str,
    blob_id: &str,
    content_type: &str,
    name: &str,
) -> String {
    template
        .replace("{accountId}", &percent_encode(account_id))
        .replace("{blobId}", &percent_encode(blob_id))
        .replace("{type}", &percent_encode(content_type))
        .replace("{name}", &percent_encode(name))
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
    }
    out
}

fn hex_digit(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::*;

    #[derive(Debug, Clone)]
    struct RecordedRequest {
        method: String,
        target: String,
        auth: Option<String>,
        body: String,
    }

    struct MockServer {
        base_url: String,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn start<F>(expected_requests: usize, handler: F) -> Self
        where
            F: Fn(usize, &str, &RecordedRequest) -> (u16, String, String) + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
            let addr = listener.local_addr().expect("local addr");
            let base_url = format!("http://{addr}");
            let base_for_thread = base_url.clone();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let requests_clone = Arc::clone(&requests);

            let handle = thread::spawn(move || {
                for idx in 0..expected_requests {
                    let (mut stream, _) = listener.accept().expect("accept");
                    let req = read_http_request(&mut stream);
                    let (status, content_type, body) = handler(idx, &base_for_thread, &req);
                    requests_clone.lock().expect("lock requests").push(req);
                    write_http_response(&mut stream, status, &content_type, &body);
                }
            });

            Self {
                base_url,
                requests,
                handle: Some(handle),
            }
        }

        fn session_url(&self) -> String {
            format!("{}/jmap/session", self.base_url)
        }

        fn requests(&self) -> Vec<RecordedRequest> {
            self.requests.lock().expect("lock requests").clone()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn read_http_request(stream: &mut TcpStream) -> RecordedRequest {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).expect("read request");
            assert!(n > 0, "unexpected EOF reading request");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };

        let header_text = String::from_utf8_lossy(&buf[..header_end]);
        let mut lines = header_text.split("\r\n");
        let start = lines.next().expect("request line");
        let mut parts = start.split_whitespace();
        let method = parts.next().expect("method").to_string();
        let target = parts.next().expect("target").to_string();

        let mut content_length = 0usize;
        let mut auth = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                if key == "content-length" {
                    content_length = val.parse().expect("content-length");
                } else if key == "authorization" {
                    auth = Some(val.to_string());
                }
            }
        }

        let mut body = buf[header_end..].to_vec();
        while body.len() < content_length {
            let n = stream.read(&mut chunk).expect("read body");
            assert!(n > 0, "unexpected EOF reading body");
            body.extend_from_slice(&chunk[..n]);
        }

        RecordedRequest {
            method,
            target,
            auth,
            body: String::from_utf8_lossy(&body[..content_length]).into_owned(),
        }
    }

    fn write_http_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) {
        let reason = match status {
            200 => "OK",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            _ => "Error",
        };
        let resp = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(resp.as_bytes()).expect("write response");
        stream.flush().expect("flush response");
    }

    fn session_json(base_url: &str, max_objects_in_set: usize) -> String {
        json!({
            "capabilities": {
                CAP_CORE: {
                    "maxObjectsInSet": max_objects_in_set
                },
                CAP_MAIL: {}
            },
            "primaryAccounts": {
                CAP_MAIL: "acc-1"
            },
            "apiUrl": format!("{base_url}/jmap/api"),
            "downloadUrl": format!("{base_url}/download/{{accountId}}/{{blobId}}/{{name}}?type={{type}}")
        })
        .to_string()
    }

    fn test_config(url: String) -> Config {
        Config {
            url,
            token: "secret-test-token".to_string(),
            default_limit: 20,
        }
    }

    #[test]
    fn resolves_keyword_aliases_and_custom_keywords() {
        assert_eq!(
            resolve_keyword_patch(&FlagAction {
                flag: "read".into(),
                remove: false,
            })
            .unwrap(),
            ("$seen".into(), true)
        );
        assert_eq!(
            resolve_keyword_patch(&FlagAction {
                flag: "unread".into(),
                remove: false,
            })
            .unwrap(),
            ("$seen".into(), false)
        );
        assert_eq!(
            resolve_keyword_patch(&FlagAction {
                flag: "unread".into(),
                remove: true,
            })
            .unwrap(),
            ("$seen".into(), true)
        );
        assert_eq!(
            resolve_keyword_patch(&FlagAction {
                flag: "star".into(),
                remove: false,
            })
            .unwrap(),
            ("$flagged".into(), true)
        );
        assert_eq!(
            resolve_keyword_patch(&FlagAction {
                flag: "Bills".into(),
                remove: false,
            })
            .unwrap(),
            ("bills".into(), true)
        );
        assert!(
            resolve_keyword_patch(&FlagAction {
                flag: "   ".into(),
                remove: false,
            })
            .is_err()
        );
    }

    #[test]
    fn expands_download_url_with_percent_encoding() {
        let url = expand_download_url(
            "https://example.test/dl/{accountId}/{blobId}/{name}?type={type}",
            "acc/1",
            "blob+id",
            "message/rfc822",
            "mail 1.eml",
        );
        assert_eq!(
            url,
            "https://example.test/dl/acc%2F1/blob%2Bid/mail%201.eml?type=message%2Frfc822"
        );
    }

    #[test]
    fn auth_failure_maps_to_exit_code_3_without_leaking_token() {
        let server = MockServer::start(1, |_, _, _| (401, "text/plain".into(), "denied".into()));
        let client = JmapClient::new(test_config(server.session_url()));
        let err = client.mailboxes().expect_err("expected auth error");
        assert_eq!(err.exit_code(), 3);
        assert!(!err.to_string().contains("secret-test-token"));
    }

    #[test]
    fn mailboxes_uses_session_discovery_and_bearer_auth() {
        let server = MockServer::start(2, |_, base_url, req| {
            assert_eq!(req.auth.as_deref(), Some("Bearer secret-test-token"));
            let body = if req.method == "GET" {
                session_json(base_url, 50)
            } else {
                json!({
                    "methodResponses": [[
                        "Mailbox/get",
                        {
                            "accountId": "acc-1",
                            "list": [{
                                "id": "mb-inbox",
                                "name": "Inbox",
                                "role": "inbox",
                                "unreadEmails": 3,
                                "totalEmails": 12
                            }]
                        },
                        "m0"
                    ]]
                })
                .to_string()
            };
            (200, "application/json".into(), body)
        });

        let client = JmapClient::new(test_config(server.session_url()));
        let boxes = client.mailboxes().expect("mailboxes");

        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0].id, "mb-inbox");
        assert_eq!(boxes[0].role.as_deref(), Some("inbox"));
        assert_eq!(boxes[0].unread, 3);
        assert_eq!(boxes[0].total, 12);

        let recorded = server.requests();
        assert_eq!(recorded[0].target, "/jmap/session");
        assert_eq!(recorded[1].target, "/jmap/api");
        assert_eq!(
            recorded[1].auth.as_deref(),
            Some("Bearer secret-test-token")
        );
    }

    #[test]
    fn list_resolves_mailbox_role_and_preserves_query_order() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let base_for_thread = base_url.clone();
        let reqs = Arc::new(Mutex::new(Vec::new()));
        let reqs_clone = Arc::clone(&reqs);

        let handle = thread::spawn(move || {
            for idx in 0..3 {
                let (mut stream, _) = listener.accept().expect("accept");
                let req = read_http_request(&mut stream);
                let body = match idx {
                    0 => session_json(&base_for_thread, 50),
                    1 => json!({
                        "methodResponses": [[
                            "Mailbox/get",
                            {
                                "accountId": "acc-1",
                                "list": [{
                                    "id": "mb-1",
                                    "name": "My Inbox",
                                    "role": "inbox",
                                    "unreadEmails": 2,
                                    "totalEmails": 2
                                }]
                            },
                            "m0"
                        ]]
                    })
                    .to_string(),
                    _ => json!({
                        "methodResponses": [
                            [
                                "Email/query",
                                { "accountId": "acc-1", "ids": ["e2", "e1"] },
                                "q0"
                            ],
                            [
                                "Email/get",
                                {
                                    "accountId": "acc-1",
                                    "list": [
                                        {
                                            "id": "e1",
                                            "threadId": "t1",
                                            "mailboxIds": { "mb-1": true },
                                            "subject": "Older",
                                            "from": [{ "name": "Alice", "email": "alice@example.com" }],
                                            "receivedAt": "2026-01-01T10:00:00Z",
                                            "keywords": {},
                                            "preview": "first"
                                        },
                                        {
                                            "id": "e2",
                                            "threadId": "t2",
                                            "mailboxIds": { "mb-1": true },
                                            "subject": "Newer",
                                            "from": [{ "name": "Bob", "email": "bob@example.com" }],
                                            "receivedAt": "2026-01-02T10:00:00Z",
                                            "keywords": { "$flagged": true },
                                            "preview": "second"
                                        }
                                    ]
                                },
                                "g0"
                            ]
                        ]
                    })
                    .to_string(),
                };
                reqs_clone.lock().expect("lock").push(req);
                write_http_response(&mut stream, 200, "application/json", &body);
            }
        });

        let client = JmapClient::new(test_config(format!("{base_url}/jmap/session")));
        let emails = client.list(Some("INBOX"), 10, true).expect("list");
        handle.join().expect("join");

        assert_eq!(emails.len(), 2);
        assert_eq!(emails[0].id, "e2");
        assert_eq!(emails[1].id, "e1");
        assert_eq!(emails[0].keywords, vec!["$flagged"]);

        let recorded = reqs.lock().expect("lock");
        let payload: Value = serde_json::from_str(&recorded[2].body).expect("json");
        assert_eq!(
            payload["methodCalls"][0][1]["filter"],
            json!({ "inMailbox": "mb-1", "notKeyword": "$seen" })
        );
        assert_eq!(payload["methodCalls"][0][1]["limit"], 10);
    }

    #[test]
    fn search_sends_filter_strings_verbatim_without_stripping_wildcards() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let base_for_thread = base_url.clone();
        let reqs = Arc::new(Mutex::new(Vec::new()));
        let reqs_clone = Arc::clone(&reqs);

        let handle = thread::spawn(move || {
            for idx in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept");
                let req = read_http_request(&mut stream);
                let body = match idx {
                    0 => session_json(&base_for_thread, 50),
                    _ => json!({
                        "methodResponses": [
                            ["Email/query", { "accountId": "acc-1", "ids": [] }, "q0"],
                            ["Email/get", { "accountId": "acc-1", "list": [] }, "g0"]
                        ]
                    })
                    .to_string(),
                };
                reqs_clone.lock().expect("lock").push(req);
                write_http_response(&mut stream, 200, "application/json", &body);
            }
        });

        let client = JmapClient::new(test_config(format!("{base_url}/jmap/session")));
        let results = client
            .search(&SearchQuery {
                text: Some("invoice".into()),
                sender: Some("x@example.com".into()),
                subject: Some("*bill*".into()),
                mailbox: None,
                unread: true,
                limit: 20,
            })
            .expect("search");
        handle.join().expect("join");

        assert!(results.is_empty());
        let recorded = reqs.lock().expect("lock");
        let payload: Value = serde_json::from_str(&recorded[1].body).expect("json");
        assert_eq!(
            payload["methodCalls"][0][1]["filter"],
            json!({
                "text": "invoice",
                "from": "x@example.com",
                "subject": "*bill*",
                "notKeyword": "$seen"
            })
        );
    }

    #[test]
    fn read_supports_text_html_and_raw_modes() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let base_for_thread = base_url.clone();

        let handle =
            thread::spawn(move || {
                for idx in 0..5 {
                    let (mut stream, _) = listener.accept().expect("accept");
                    let req = read_http_request(&mut stream);
                    let (content_type, body) = match idx {
                    0 => ("application/json", session_json(&base_for_thread, 50)),
                    1 => (
                        "application/json",
                        json!({
                            "methodResponses": [[
                                "Email/get",
                                {
                                    "accountId": "acc-1",
                                    "list": [{
                                        "id": "e1",
                                        "threadId": "t1",
                                        "mailboxIds": { "mb-1": true },
                                        "subject": "Hello",
                                        "from": [{ "name": "Alice", "email": "alice@example.com" }],
                                        "to": [{ "email": "bob@example.com" }],
                                        "cc": [],
                                        "receivedAt": "2026-01-01T10:00:00Z",
                                        "keywords": { "$seen": true },
                                        "textBody": [{ "partId": "p1" }],
                                        "bodyValues": { "p1": { "value": "Plain text body" } }
                                    }]
                                },
                                "r0"
                            ]]
                        })
                        .to_string(),
                    ),
                    2 => (
                        "application/json",
                        json!({
                            "methodResponses": [[
                                "Email/get",
                                {
                                    "accountId": "acc-1",
                                    "list": [{
                                        "id": "e1",
                                        "threadId": "t1",
                                        "mailboxIds": { "mb-1": true },
                                        "subject": "Hello",
                                        "from": [{ "email": "alice@example.com" }],
                                        "to": [{ "email": "bob@example.com" }],
                                        "cc": [],
                                        "receivedAt": "2026-01-01T10:00:00Z",
                                        "keywords": {},
                                        "htmlBody": [{ "partId": "h1" }],
                                        "bodyValues": { "h1": { "value": "<p>Hi</p>" } }
                                    }]
                                },
                                "r0"
                            ]]
                        })
                        .to_string(),
                    ),
                    3 => (
                        "application/json",
                        json!({
                            "methodResponses": [[
                                "Email/get",
                                {
                                    "accountId": "acc-1",
                                    "list": [{
                                        "id": "e1",
                                        "threadId": "t1",
                                        "mailboxIds": { "mb-1": true },
                                        "subject": "Hello",
                                        "from": [],
                                        "to": [],
                                        "cc": [],
                                        "receivedAt": "2026-01-01T10:00:00Z",
                                        "keywords": {},
                                        "blobId": "blob-123"
                                    }]
                                },
                                "r0"
                            ]]
                        })
                        .to_string(),
                    ),
                    _ => {
                        assert_eq!(
                            req.target,
                            "/download/acc-1/blob-123/e1.eml?type=message%2Frfc822"
                        );
                        ("message/rfc822", "Subject: Hello\r\n\r\nRaw body".to_string())
                    }
                };
                    write_http_response(&mut stream, 200, content_type, &body);
                }
            });

        let client = JmapClient::new(test_config(format!("{base_url}/jmap/session")));
        let text_mail = client.read("e1", ReadMode::Text).expect("read text");
        assert_eq!(text_mail.body_text.as_deref(), Some("Plain text body"));
        assert!(text_mail.body_html.is_none());

        let html_mail = client.read("e1", ReadMode::Html).expect("read html");
        assert_eq!(html_mail.body_html.as_deref(), Some("<p>Hi</p>"));
        assert!(html_mail.body_text.is_none());

        let raw_mail = client.read("e1", ReadMode::Raw).expect("read raw");
        assert_eq!(
            raw_mail.raw.as_deref(),
            Some("Subject: Hello\r\n\r\nRaw body")
        );
        handle.join().expect("join");
    }

    #[test]
    fn flag_chunks_by_max_objects_in_set_and_reports_failures() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let base_for_thread = base_url.clone();
        let reqs = Arc::new(Mutex::new(Vec::new()));
        let reqs_clone = Arc::clone(&reqs);

        let handle = thread::spawn(move || {
            for idx in 0..4 {
                let (mut stream, _) = listener.accept().expect("accept");
                let req = read_http_request(&mut stream);
                let body = match idx {
                    0 => session_json(&base_for_thread, 2),
                    1 => json!({
                        "methodResponses": [[
                            "Email/set",
                            {
                                "accountId": "acc-1",
                                "updated": { "e1": null, "e2": null }
                            },
                            "s0"
                        ]]
                    })
                    .to_string(),
                    2 => json!({
                        "methodResponses": [[
                            "Email/set",
                            {
                                "accountId": "acc-1",
                                "updated": { "e3": null },
                                "notUpdated": {
                                    "e4": { "type": "notFound", "description": "Email not found" }
                                }
                            },
                            "s0"
                        ]]
                    })
                    .to_string(),
                    _ => json!({
                        "methodResponses": [[
                            "Email/set",
                            {
                                "accountId": "acc-1",
                                "updated": { "e5": null }
                            },
                            "s0"
                        ]]
                    })
                    .to_string(),
                };
                reqs_clone.lock().expect("lock").push(req);
                write_http_response(&mut stream, 200, "application/json", &body);
            }
        });

        let client = JmapClient::new(test_config(format!("{base_url}/jmap/session")));
        let ids: Vec<String> = ["e1", "e2", "e3", "e4", "e5"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let res = client
            .flag(
                &FlagAction {
                    flag: "Bills".into(),
                    remove: false,
                },
                &ids,
            )
            .expect("flag");
        handle.join().expect("join");

        assert_eq!(res.updated, vec!["e1", "e2", "e3", "e5"]);
        assert_eq!(res.failed.len(), 1);
        assert_eq!(res.failed[0].id, "e4");
        assert_eq!(res.failed[0].error, "Email not found");

        let recorded = reqs.lock().expect("lock");
        let first_call: Value = serde_json::from_str(&recorded[1].body).expect("json");
        assert_eq!(
            first_call["methodCalls"][0][1]["update"]["e1"],
            json!({ "keywords/bills": true })
        );
        assert_eq!(recorded.len(), 4);
    }

    #[test]
    fn flag_with_empty_ids_makes_no_requests() {
        let client = JmapClient::new(test_config("http://127.0.0.1:1/never".into()));
        let res = client
            .flag(
                &FlagAction {
                    flag: "read".into(),
                    remove: false,
                },
                &[],
            )
            .expect("empty flag");
        assert!(res.updated.is_empty());
        assert!(res.failed.is_empty());
    }

    #[test]
    fn read_not_found_and_method_error_map_correctly() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let base_for_thread = base_url.clone();

        let handle = thread::spawn(move || {
            for idx in 0..3 {
                let (mut stream, _) = listener.accept().expect("accept");
                let _ = read_http_request(&mut stream);
                let body = match idx {
                    0 => session_json(&base_for_thread, 50),
                    1 => json!({
                        "methodResponses": [[
                            "Email/get",
                            {
                                "accountId": "acc-1",
                                "list": [],
                                "notFound": ["missing"]
                            },
                            "r0"
                        ]]
                    })
                    .to_string(),
                    _ => json!({
                        "methodResponses": [[
                            "error",
                            {
                                "type": "invalidArguments",
                                "description": "bad filter"
                            },
                            "m0"
                        ]]
                    })
                    .to_string(),
                };
                write_http_response(&mut stream, 200, "application/json", &body);
            }
        });

        let client = JmapClient::new(test_config(format!("{base_url}/jmap/session")));
        let missing = client
            .read("missing", ReadMode::Text)
            .expect_err("not found");
        assert_eq!(missing.exit_code(), 4);

        let method_err = client.mailboxes().expect_err("method error");
        assert_eq!(method_err.exit_code(), 1);
        assert!(method_err.to_string().contains("bad filter"));

        handle.join().expect("join");
    }
}
