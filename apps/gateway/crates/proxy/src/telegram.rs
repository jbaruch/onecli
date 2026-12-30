//! Local Telegram is an alternate transport for an already granted path.
//! No caller selects the upstream, supplies a credential or sees a server path.
use crate::response;
use context::ForwardResponseBody;
use hyper::{HeaderMap, Method, Response, StatusCode as Status};
use serde_json::{json, Value};
#[cfg(target_os = "linux")]
use std::time::Duration;
use std::{
    net::{IpAddr, Ipv4Addr},
    sync::OnceLock,
};

#[cfg(target_os = "linux")]
mod files;
pub(crate) const ADDRESS: IpAddr = IpAddr::V4(Ipv4Addr::new(172, 30, 251, 2));
const ROOT: &str = "/var/lib/telegram/downloads";
static LOCAL: OnceLock<Local> = OnceLock::new();
type Reply = Response<ForwardResponseBody>;

struct Local {
    id: String,
    client: reqwest::Client,
    #[cfg(target_os = "linux")]
    files: files::Store,
}

pub fn start() -> anyhow::Result<()> {
    let Some(id) = std::env::var_os("ONECLI_TELEGRAM_LOCAL_BOT_ID") else {
        return Ok(());
    };
    let id = id
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid Telegram bot ID"))?;
    anyhow::ensure!(
        id.parse::<u64>()
            .is_ok_and(|n| n > 0 && n.to_string() == id),
        "invalid Telegram bot ID"
    );
    #[cfg(not(target_os = "linux"))]
    anyhow::bail!("local Telegram requires Linux");
    #[cfg(target_os = "linux")]
    {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve("telegram-bot-api", (ADDRESS, 8081).into())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(900))
            .build()?;
        let files = files::Store::mount()
            .map_err(|_| anyhow::anyhow!("Telegram download mount unavailable"))?;
        LOCAL
            .set(Local { id, client, files })
            .map_err(|_| anyhow::anyhow!("duplicate Telegram route"))?;
        tokio::spawn(async {
            let store = &LOCAL.get().unwrap().files;
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                store.expire();
            }
        });
        Ok(())
    }
}

fn split(path: &str) -> Option<(bool, &str, &str)> {
    let (file, path) = match path.strip_prefix("/file") {
        Some(p) => (true, p),
        None => (false, path),
    };
    let path = path.strip_prefix("/bot")?;
    let end = path.find(['/', '?']).unwrap_or(path.len());
    let (token, rest) = path.split_at(end);
    let tail = rest.strip_prefix('/').unwrap_or("");
    Some((file, token, tail))
}

fn telegram(host: &str) -> bool {
    common::util::strip_port(host)
        .trim_end_matches('.')
        .eq_ignore_ascii_case("api.telegram.org")
}

pub(crate) fn intercept(host: &str, original: &str, injected: &str) -> bool {
    telegram(host) && selected(LOCAL.get().map(|l| l.id.as_str()), original, injected)
}

fn selected(id: Option<&str>, original: &str, injected: &str) -> bool {
    [original, injected].iter().any(|path| {
        let Some((file, token, tail)) = split(path) else {
            return false;
        };
        (file && tail.starts_with("onecli/"))
            || id.is_some_and(|id| token.split_once(':').is_some_and(|(bot, _)| bot == id))
    })
}

struct Target<'a> {
    file: bool,
    token: &'a str,
    tail: &'a str,
}

fn target<'a>(
    id: &str,
    host: &str,
    scheme: &str,
    original: &str,
    injected: &'a str,
) -> Result<Target<'a>, Status> {
    let (file, token, tail) = split(injected).ok_or(Status::FORBIDDEN)?;
    let suffix = token
        .strip_prefix(id)
        .and_then(|s| s.strip_prefix(':'))
        .ok_or(Status::FORBIDDEN)?;
    if scheme != "https"
        || !matches!(
            host.to_ascii_lowercase().as_str(),
            "api.telegram.org" | "api.telegram.org:443"
        )
        || suffix.is_empty()
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || original == injected
        || split(original) != Some((file, &format!("{id}:onecli-managed"), tail))
    {
        return Err(Status::FORBIDDEN);
    }
    let name = tail.split('?').next().unwrap_or_default();
    if !file
        && (name.is_empty()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric())
            || name.eq_ignore_ascii_case("setWebhook"))
    {
        return Err(Status::FORBIDDEN);
    }
    Ok(Target { file, token, tail })
}

pub(crate) fn error(status: Status) -> Reply {
    response::json_error(
        status,
        json!({"ok":false,"error_code":status.as_u16(),"description":"Local Telegram request failed"}),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle(
    host: &str,
    scheme: &str,
    original: &str,
    injected: &str,
    vault: Option<&str>,
    method: Method,
    headers: &HeaderMap,
    body: reqwest::Body,
    record_call: impl FnOnce(),
) -> Reply {
    let Some(local) = LOCAL.get() else {
        return error(Status::NOT_FOUND);
    };
    let Some(vault) = vault else {
        return error(Status::FORBIDDEN);
    };
    let Ok(target) = target(&local.id, host, scheme, original, injected) else {
        return error(Status::FORBIDDEN);
    };
    let mut reply = local
        .send(target, vault, method, headers, body, record_call)
        .await
        .unwrap_or_else(error);
    reply.headers_mut().insert(
        "cache-control",
        hyper::header::HeaderValue::from_static("no-store"),
    );
    reply
}

impl Local {
    async fn send(
        &self,
        target: Target<'_>,
        vault: &str,
        method: Method,
        headers: &HeaderMap,
        body: reqwest::Body,
        record_call: impl FnOnce(),
    ) -> Result<Reply, Status> {
        let Target { file, token, tail } = target;
        #[cfg(not(target_os = "linux"))]
        if file {
            return Err(Status::FORBIDDEN);
        }
        #[cfg(target_os = "linux")]
        if file {
            return self.files.access(vault, &method, tail);
        }
        if !matches!(method, Method::GET | Method::POST) {
            return Err(Status::METHOD_NOT_ALLOWED);
        }
        let (name, query) = tail.split_once('?').unwrap_or((tail, ""));
        let download = name.eq_ignore_ascii_case("getFile");
        let mut request = self.client.request(
            if download { Method::POST } else { method },
            format!("http://telegram-bot-api:8081/bot{token}/{name}"),
        );
        let file_request = if download {
            let file = FileRequest::parse(query, body).await?;
            request = request.json(&file);
            Some(file)
        } else {
            if let Some(ty) = headers.get("content-type") {
                request = request.header("content-type", ty)
            }
            if !query.is_empty() {
                request =
                    request.query(&form_urlencoded::parse(query.as_bytes()).collect::<Vec<_>>());
            }
            request = request.body(body);
            None
        };
        #[cfg(not(target_os = "linux"))]
        let _ = (file_request, vault);
        #[cfg(target_os = "linux")]
        let _stage = if let Some(file) = &file_request {
            match self.files.reserve(vault, file)? {
                files::Reservation::Stage(permit) => Some(permit),
                files::Reservation::Replay(value) => return Ok(response::json(Status::OK, value)),
            }
        } else {
            None
        };
        let mut resp = request
            .send()
            .await
            .map_err(|_| Status::SERVICE_UNAVAILABLE)?;
        record_call();
        let status = resp.status();
        if download && status == Status::INSUFFICIENT_STORAGE {
            return Err(status);
        }
        if !status.is_success() && !status.is_client_error() {
            return Err(Status::SERVICE_UNAVAILABLE);
        }
        // Successful getFile envelopes are retained for replay for the life of a claim.
        let max_json = if download && status.is_success() {
            16 * 1024
        } else {
            16 * 1024 * 1024
        };
        let mut bytes = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|_| Status::SERVICE_UNAVAILABLE)?
        {
            if bytes.len() + chunk.len() > max_json {
                return Err(Status::BAD_GATEWAY);
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| Status::BAD_GATEWAY)?;
        if !status.is_success() {
            if download && value["description"] == "Bad Request: file is too big" {
                return Err(Status::PAYLOAD_TOO_LARGE);
            }
            // Telegram may quote message text in diagnostics. Return only fixed reasons.
            let reason = value["description"].as_str().unwrap_or_default();
            let reason = reason.strip_prefix("Bad Request: ").unwrap_or(reason);
            let kind = reason.split_once(':').map_or(reason, |(kind, _)| kind);
            let description = match status {
                Status::BAD_REQUEST if kind.eq_ignore_ascii_case("can't parse entities") => {
                    "Bad Request: can't parse entities"
                }
                Status::BAD_REQUEST
                    if reason.eq_ignore_ascii_case("message to be replied not found") =>
                {
                    "Bad Request: message to be replied not found"
                }
                Status::BAD_REQUEST if kind == "message is not modified" => {
                    "Bad Request: message is not modified"
                }
                Status::BAD_REQUEST if reason == "chat not found" => "Bad Request: chat not found",
                Status::FORBIDDEN if reason == "Forbidden: bot was blocked by the user" => {
                    "Forbidden: bot was blocked by the user"
                }
                _ => "Telegram rejected request",
            };
            let mut safe =
                json!({"ok":false,"error_code":status.as_u16(),"description":description});
            for key in ["retry_after", "migrate_to_chat_id"] {
                if let Some(n) = value["parameters"][key].as_i64() {
                    safe["parameters"][key] = json!(n)
                }
            }
            return Ok(response::json(status, safe));
        }
        if value["ok"] != true {
            return Err(Status::BAD_GATEWAY);
        }
        #[cfg(target_os = "linux")]
        if let Some(file) = &file_request {
            let reply = self.files.claim(vault, file, token, value)?;
            return Ok(response::json(status, reply));
        }
        validate_reply(&value, token)?;
        Ok(response::json(status, value))
    }
}

fn validate_reply(value: &Value, token: &str) -> Result<(), Status> {
    let encoded = value.to_string();
    if encoded.contains(token)
        || encoded.contains(&token.replace(':', "~"))
        || has_local_file_path(value)
    {
        return Err(Status::BAD_GATEWAY);
    }
    Ok(())
}

fn has_local_file_path(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(name, value)| {
            (name == "file_path" && value.as_str().is_some_and(|path| path.starts_with(ROOT)))
                || has_local_file_path(value)
        }),
        Value::Array(items) => items.iter().any(has_local_file_path),
        _ => false,
    }
}

// Normalize getFile so the ID reserved by the gateway is exactly what the
// server receives, even with conflicting query and body parameters.
#[derive(serde::Serialize)]
struct FileRequest {
    file_id: String,
    onecli_large_video: bool,
}

impl FileRequest {
    async fn parse(query: &str, body: reqwest::Body) -> Result<Self, Status> {
        let bytes = crate::body::buffer_body(body)
            .await
            .map_err(|_| Status::BAD_REQUEST)?;
        let (id, large) = if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            (
                value["file_id"].as_str().map(String::from),
                value["onecli_large_video"] == true,
            )
        } else {
            let mut fields =
                form_urlencoded::parse(&bytes).chain(form_urlencoded::parse(query.as_bytes()));
            let id = fields
                .clone()
                .find(|(k, _)| k == "file_id")
                .map(|(_, id)| id.into_owned());
            let large = fields
                .find(|(k, _)| k == "onecli_large_video")
                .is_some_and(|(_, v)| v == "true");
            (id, large)
        };
        Ok(Self {
            file_id: id
                .filter(|id| !id.is_empty() && id.len() <= 4096)
                .ok_or(Status::BAD_REQUEST)?,
            onecli_large_video: large,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_bot_paths_are_intercepted_and_rejected() {
        for query in ["", "?x=/getMe"] {
            let original = format!("/bot42:onecli-managed{query}");
            let injected = format!("/bot42:fixture{query}");
            assert!(selected(Some("42"), &original, &injected));
            assert!(target("42", "api.telegram.org", "https", &original, &injected).is_err());
        }
    }

    #[test]
    fn only_the_granted_bot_and_exact_origin_move() {
        let original = "/bot42:onecli-managed/getUpdates";
        let injected = "/bot42:fixture/getUpdates";
        assert!(!selected(None, original, injected));
        assert!(!selected(Some("4"), original, injected));
        assert!(selected(Some("42"), original, injected));
        assert!(selected(None, "/file/bot42:onecli-managed/onecli/a", ""));
        assert!(target("42", "api.telegram.org:443", "https", original, injected).is_ok());
        for (scheme, host) in [
            ("http", "api.telegram.org"),
            ("https", "api.telegram.org:8443"),
            ("https", "example.org"),
        ] {
            assert!(target("42", host, scheme, original, injected).is_err())
        }
        for (before, after) in [
            (original, original),
            (original, "/bot43:fixture/getUpdates"),
            (
                "/bot42:onecli-managed/SeTwEbHoOk",
                "/bot42:fixture/SeTwEbHoOk",
            ),
            (
                "/bot42:onecli-managed/%73etWebhook",
                "/bot42:fixture/%73etWebhook",
            ),
            (
                "/bot42:onecli-managed/test/getFile",
                "/bot42:fixture/test/getFile",
            ),
        ] {
            assert!(target("42", "api.telegram.org", "https", before, after).is_err())
        }
    }
}
