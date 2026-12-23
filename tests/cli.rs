use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const CAP_CORE: &str = "urn:ietf:params:jmap:core";
const CAP_MAIL: &str = "urn:ietf:params:jmap:mail";
const TEST_TOKEN: &str = "secret-cli-token";

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_mail-cli")
}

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
        let base_url = format!("http://{}", listener.local_addr().expect("local addr"));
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
        if !thread::panicking()
            && let Some(handle) = self.handle.take()
        {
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

fn session_json(base_url: &str) -> String {
    json!({
        "capabilities": {
            CAP_CORE: { "maxObjectsInSet": 50 },
            CAP_MAIL: {}
        },
        "primaryAccounts": { CAP_MAIL: "acc-1" },
        "apiUrl": format!("{base_url}/jmap/api"),
        "downloadUrl": format!("{base_url}/download/{{accountId}}/{{blobId}}/{{name}}?type={{type}}")
    })
    .to_string()
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("mail-cli-{label}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_cli(args: &[&str], env: &[(&str, &str)], stdin_data: Option<&str>) -> Output {
    let mut cmd = Command::new(bin_path());
    cmd.args(args)
        .env_remove("MAIL_CLI_URL")
        .env_remove("MAIL_CLI_TOKEN")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("HOME")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    for (k, v) in env {
        cmd.env(k, v);
    }

    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child = cmd.spawn().expect("spawn mail-cli");
    if let Some(data) = stdin_data {
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(data.as_bytes())
            .expect("write stdin");
    }
    child.wait_with_output().expect("wait mail-cli")
}

#[test]
fn mailboxes_piped_defaults_to_ids_and_json_flag_outputs_array() {
    let server = MockServer::start(4, |_, base_url, req| {
        let body = if req.method == "GET" {
            session_json(base_url)
        } else {
            json!({
                "methodResponses": [[
                    "Mailbox/get",
                    {
                        "accountId": "acc-1",
                        "list": [
                            {
                                "id": "mb-1",
                                "name": "Inbox",
                                "role": "inbox",
                                "unreadEmails": 2,
                                "totalEmails": 10
                            },
                            {
                                "id": "mb-2",
                                "name": "Sent",
                                "role": "sent",
                                "unreadEmails": 0,
                                "totalEmails": 5
                            }
                        ]
                    },
                    "m0"
                ]]
            })
            .to_string()
        };
        (200, "application/json".into(), body)
    });

    let env = [
        ("MAIL_CLI_URL", server.session_url()),
        ("MAIL_CLI_TOKEN", TEST_TOKEN.to_string()),
    ];
    let env_refs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();

    let piped = run_cli(&["mailboxes"], &env_refs, None);
    assert_eq!(piped.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&piped.stdout), "mb-1\nmb-2\n");
    assert!(piped.stderr.is_empty());

    let as_json = run_cli(&["mailboxes", "--json"], &env_refs, None);
    assert_eq!(as_json.status.code(), Some(0));
    assert!(as_json.stderr.is_empty());
    let parsed: Value = serde_json::from_slice(&as_json.stdout).expect("valid json");
    assert_eq!(parsed[0]["id"], "mb-1");
    assert_eq!(parsed[0]["unread"], 2);
    assert_eq!(parsed[1]["role"], "sent");
}

#[test]
fn search_pipes_ids_into_flag_pipeline() {
    let server = MockServer::start(4, |idx, base_url, _req| {
        let body = match idx {
            0 => session_json(base_url),
            1 => json!({
                "methodResponses": [
                    ["Email/query", { "accountId": "acc-1", "ids": ["e1", "e2"] }, "q0"],
                    [
                        "Email/get",
                        {
                            "accountId": "acc-1",
                            "list": [
                                {
                                    "id": "e1",
                                    "threadId": "t1",
                                    "mailboxIds": { "mb-1": true },
                                    "subject": "Bill 1",
                                    "from": [{ "email": "x@example.com" }],
                                    "receivedAt": "2026-01-02T10:00:00Z",
                                    "keywords": {},
                                    "preview": "one"
                                },
                                {
                                    "id": "e2",
                                    "threadId": "t2",
                                    "mailboxIds": { "mb-1": true },
                                    "subject": "Bill 2",
                                    "from": [{ "email": "x@example.com" }],
                                    "receivedAt": "2026-01-01T10:00:00Z",
                                    "keywords": {},
                                    "preview": "two"
                                }
                            ]
                        },
                        "g0"
                    ]
                ]
            })
            .to_string(),
            2 => session_json(base_url),
            _ => json!({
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
        };
        (200, "application/json".into(), body)
    });

    let session_url = server.session_url();
    let env = [
        ("MAIL_CLI_URL", session_url.as_str()),
        ("MAIL_CLI_TOKEN", TEST_TOKEN),
    ];

    let search = run_cli(
        &["search", "--sender", "x@example.com", "--subject", "*bill*"],
        &env,
        None,
    );
    assert_eq!(search.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&search.stdout), "e1\ne2\n");
    assert!(search.stderr.is_empty());

    let piped_ids = String::from_utf8(search.stdout).expect("utf8 ids");
    let flag = run_cli(&["flag", "bills"], &env, Some(&piped_ids));
    assert_eq!(flag.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&flag.stdout), "e1\ne2\n");
    assert!(flag.stderr.is_empty());

    let recorded = server.requests();
    assert_eq!(recorded[0].target, "/jmap/session");
    assert_eq!(recorded[1].target, "/jmap/api");
    assert_eq!(recorded[1].auth.as_deref(), Some("Bearer secret-cli-token"));
    let search_req: Value = serde_json::from_str(&recorded[1].body).expect("search json");
    assert_eq!(
        search_req["methodCalls"][0][1]["filter"]["subject"],
        "*bill*"
    );
    let flag_req: Value = serde_json::from_str(&recorded[3].body).expect("flag json");
    assert_eq!(
        flag_req["methodCalls"][0][1]["update"]["e1"],
        json!({ "keywords/bills": true })
    );
}

#[test]
fn read_piped_outputs_content_by_default_and_json_when_requested() {
    let server = MockServer::start(4, |_, base_url, req| {
        let body = if req.method == "GET" {
            session_json(base_url)
        } else {
            json!({
                "methodResponses": [[
                    "Email/get",
                    {
                        "accountId": "acc-1",
                        "list": [{
                            "id": "e42",
                            "threadId": "t42",
                            "mailboxIds": { "mb-1": true },
                            "subject": "Quarterly Invoice",
                            "from": [{ "name": "Billing", "email": "billing@example.com" }],
                            "to": [{ "email": "me@example.com" }],
                            "cc": [],
                            "receivedAt": "2026-01-03T12:00:00Z",
                            "keywords": { "$seen": true },
                            "textBody": [{ "partId": "p1" }],
                            "bodyValues": { "p1": { "value": "Total due: 42 EUR" } }
                        }]
                    },
                    "r0"
                ]]
            })
            .to_string()
        };
        (200, "application/json".into(), body)
    });

    let session_url = server.session_url();
    let env = [
        ("MAIL_CLI_URL", session_url.as_str()),
        ("MAIL_CLI_TOKEN", TEST_TOKEN),
    ];

    let text_out = run_cli(&["read", "e42"], &env, None);
    assert_eq!(text_out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(stdout.contains("Subject: Quarterly Invoice"));
    assert!(stdout.contains("Total due: 42 EUR"));
    assert!(text_out.stderr.is_empty());

    let json_out = run_cli(&["read", "--format", "json"], &env, Some("e42\n"));
    assert_eq!(json_out.status.code(), Some(0));
    let parsed: Value = serde_json::from_slice(&json_out.stdout).expect("valid json");
    assert_eq!(parsed["id"], "e42");
    assert_eq!(parsed["bodyText"], "Total due: 42 EUR");
}

#[test]
fn flag_empty_pipe_exits_zero_without_config() {
    let empty_xdg = unique_temp_dir("empty-xdg");
    let out = run_cli(
        &["flag", "bills"],
        &[("XDG_CONFIG_HOME", empty_xdg.to_str().expect("utf8 path"))],
        Some("  \n\n"),
    );
    let _ = fs::remove_dir_all(&empty_xdg);

    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

#[test]
fn exit_codes_match_spec_for_usage_config_auth_not_found_and_api_errors() {
    // Exit 2: mutually exclusive flags, missing search filter, zero limit
    let conflict_fmt = run_cli(&["mailboxes", "--json", "--format", "ids"], &[], None);
    assert_eq!(conflict_fmt.status.code(), Some(2));

    let conflict_read = run_cli(&["read", "e1", "--raw", "--html"], &[], None);
    assert_eq!(conflict_read.status.code(), Some(2));

    let empty_search = run_cli(&["search"], &[], None);
    assert_eq!(empty_search.status.code(), Some(2));

    let zero_limit = run_cli(&["list", "--limit", "0"], &[], None);
    assert_eq!(zero_limit.status.code(), Some(2));

    // Exit 3: missing config
    let empty_xdg = unique_temp_dir("missing-cfg");
    let missing_cfg = run_cli(
        &["mailboxes"],
        &[("XDG_CONFIG_HOME", empty_xdg.to_str().expect("utf8 path"))],
        None,
    );
    let _ = fs::remove_dir_all(&empty_xdg);
    assert_eq!(missing_cfg.status.code(), Some(3));
    assert!(missing_cfg.stdout.is_empty());

    // Exit 3: auth failure without leaking token
    let auth_server = MockServer::start(1, |_, _, _| (401, "text/plain".into(), "denied".into()));
    let auth_url = auth_server.session_url();
    let auth_fail = run_cli(
        &["mailboxes"],
        &[
            ("MAIL_CLI_URL", auth_url.as_str()),
            ("MAIL_CLI_TOKEN", TEST_TOKEN),
        ],
        None,
    );
    assert_eq!(auth_fail.status.code(), Some(3));
    assert!(auth_fail.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&auth_fail.stderr).contains(TEST_TOKEN));

    // Exit 4 (notFound)
    let err_server = MockServer::start(2, |idx, base_url, _req| {
        let body = match idx {
            0 => session_json(base_url),
            _ => json!({
                "methodResponses": [[
                    "Email/get",
                    { "accountId": "acc-1", "list": [], "notFound": ["nope"] },
                    "r0"
                ]]
            })
            .to_string(),
        };
        (200, "application/json".into(), body)
    });
    let err_url = err_server.session_url();
    let env = [
        ("MAIL_CLI_URL", err_url.as_str()),
        ("MAIL_CLI_TOKEN", TEST_TOKEN),
    ];

    let not_found = run_cli(&["read", "nope"], &env, None);
    assert_eq!(not_found.status.code(), Some(4));

    let err_server_api = MockServer::start(2, |idx, base_url, _req| {
        let body = match idx {
            0 => session_json(base_url),
            _ => json!({
                "methodResponses": [[
                    "error",
                    { "type": "serverFail", "description": "boom" },
                    "m0"
                ]]
            })
            .to_string(),
        };
        (200, "application/json".into(), body)
    });
    let api_url = err_server_api.session_url();
    let api_fail = run_cli(
        &["mailboxes"],
        &[
            ("MAIL_CLI_URL", api_url.as_str()),
            ("MAIL_CLI_TOKEN", TEST_TOKEN),
        ],
        None,
    );
    assert_eq!(api_fail.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&api_fail.stderr).contains("boom"));
}

#[cfg(unix)]
#[test]
fn config_file_permissions_warn_on_stderr_only_when_permissive() {
    use std::os::unix::fs::PermissionsExt;

    let server = MockServer::start(4, |_, base_url, req| {
        let body = if req.method == "GET" {
            session_json(base_url)
        } else {
            json!({
                "methodResponses": [[
                    "Mailbox/get",
                    {
                        "accountId": "acc-1",
                        "list": [{
                            "id": "mb-1",
                            "name": "Inbox",
                            "role": "inbox",
                            "unreadEmails": 0,
                            "totalEmails": 1
                        }]
                    },
                    "m0"
                ]]
            })
            .to_string()
        };
        (200, "application/json".into(), body)
    });

    let xdg = unique_temp_dir("perms-xdg");
    let cfg_dir = xdg.join("mail-cli");
    fs::create_dir_all(&cfg_dir).expect("create cfg dir");
    let cfg_path = cfg_dir.join("config.toml");
    fs::write(
        &cfg_path,
        format!(
            "url = \"{}\"\ntoken = \"{TEST_TOKEN}\"\n",
            server.session_url()
        ),
    )
    .expect("write config");

    fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o644)).expect("chmod 644");
    let loose = run_cli(
        &["mailboxes"],
        &[("XDG_CONFIG_HOME", xdg.to_str().expect("utf8 path"))],
        None,
    );
    assert_eq!(loose.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&loose.stdout), "mb-1\n");
    assert!(String::from_utf8_lossy(&loose.stderr).contains("chmod 600"));

    fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o600)).expect("chmod 600");
    let strict = run_cli(
        &["mailboxes"],
        &[("XDG_CONFIG_HOME", xdg.to_str().expect("utf8 path"))],
        None,
    );
    let _ = fs::remove_dir_all(&xdg);

    assert_eq!(strict.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&strict.stdout), "mb-1\n");
    assert!(strict.stderr.is_empty());
}
