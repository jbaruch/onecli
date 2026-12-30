//! One process owns the mount's claims. Paths returned by TDLib are untrusted.
//! All operations below the trusted mount are relative to open directories.
use super::{validate_reply, FileRequest, Reply, Status, ROOT};
use context::{BodyError, BodyStream};
use http_body_util::{Either, Full, StreamBody};
use hyper::{
    body::{Bytes, Frame},
    Method, Response,
};
use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags, ResolveFlags};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedMutexGuard},
    time::Instant,
};
use uuid::Uuid;

const MAX: u64 = 2_000_000_000;
const ORDINARY_MAX: u64 = 20 << 20;
const ORDINARY_SLOTS: usize = 2;
const IDLE: Duration = Duration::from_secs(900);
const PRIVATE: &str = ".claims";

pub(super) struct Store {
    root: File,
    private: File,
    staging: Mutex<HashMap<String, bool>>,
    readers: Arc<tokio::sync::Semaphore>,
    claims: Mutex<HashMap<String, Claim>>,
}

pub(super) enum Reservation<'a> {
    Stage(Stage<'a>),
    Replay(Value),
}

pub(super) struct Stage<'a> {
    store: &'a Store,
    id: &'a str,
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        self.store.staging.lock().unwrap().remove(self.id);
    }
}

impl FileRequest {
    fn limit(&self) -> u64 {
        if self.onecli_large_video {
            MAX
        } else {
            ORDINARY_MAX
        }
    }
}

struct Claim {
    vault: String,
    reply: Value,
    id: String,
    inode: u64,
    len: u64,
    state: Arc<AsyncMutex<State>>,
    reader: Weak<Mutex<Option<Reader>>>,
}
struct State {
    last: Instant,
    complete: bool,
    deleted: bool,
}

fn beneath(dir: &File, path: &Path, flags: OFlags) -> Result<File, Status> {
    fs::openat2(
        dir,
        path,
        flags | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map(File::from)
    .map_err(|_| Status::FORBIDDEN)
}

fn regular(dir: &File, path: &Path) -> Result<(File, u64, u64), Status> {
    let file = beneath(dir, path, OFlags::RDONLY)?;
    let m = file.metadata().map_err(|_| Status::NOT_FOUND)?;
    if !m.is_file() || m.nlink() != 1 {
        return Err(Status::FORBIDDEN);
    }
    Ok((file, m.ino(), m.len()))
}

fn remove(dir: &File, name: &str) -> Result<(), Status> {
    match fs::unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(_) => Err(Status::SERVICE_UNAVAILABLE),
    }
}

// Never descend through a symlink or another mount. Only the dedicated
// download mount is walked. Leave TDLib's directory structure in place.
fn sweep(dir: &File, startup: bool, depth: usize) -> Result<(), Status> {
    let entries = fs::Dir::read_from(dir).map_err(|_| Status::SERVICE_UNAVAILABLE)?;
    for entry in entries {
        let entry = entry.map_err(|_| Status::SERVICE_UNAVAILABLE)?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if matches!(name, "." | "..") || (depth == 0 && name == PRIVATE && !startup) {
            continue;
        }
        let Ok(file) = beneath(dir, Path::new(name), OFlags::RDONLY) else {
            continue;
        };
        let Ok(m) = file.metadata() else { continue };
        if m.is_dir() && depth < 8 {
            sweep(&file, startup, depth + 1)?;
        } else if m.is_file()
            && (startup
                || m.modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age >= IDLE))
        {
            remove(dir, name)?;
        }
    }
    Ok(())
}

impl Store {
    // Refuse a missing mount or an unbounded fallback to the root filesystem
    // before doing any cleanup. A second gateway must not sweep live claims.
    pub(super) fn mount() -> Result<Self, Status> {
        let root = File::open(ROOT).map_err(|_| Status::SERVICE_UNAVAILABLE)?;
        let stat = fs::fstatvfs(&root).map_err(|_| Status::INSUFFICIENT_STORAGE)?;
        let capacity = stat.f_blocks.saturating_mul(stat.f_frsize);
        if !(MAX..=4 * 1024 * 1024 * 1024).contains(&capacity)
            || stat.f_files == 0
            || stat.f_files > 8192
        {
            return Err(Status::INSUFFICIENT_STORAGE);
        }
        Self::open(root)
    }

    fn open(root: File) -> Result<Self, Status> {
        fs::flock(&root, fs::FlockOperation::NonBlockingLockExclusive)
            .map_err(|_| Status::SERVICE_UNAVAILABLE)?;
        match fs::mkdirat(&root, PRIVATE, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => (),
            Err(_) => return Err(Status::SERVICE_UNAVAILABLE),
        }
        let private = beneath(&root, Path::new(PRIVATE), OFlags::DIRECTORY)?;
        sweep(&root, true, 0)?;
        Ok(Self {
            root,
            private,
            staging: Mutex::default(),
            readers: Arc::new(tokio::sync::Semaphore::new(4)),
            claims: Mutex::default(),
        })
    }

    pub(super) fn reserve<'a>(
        &'a self,
        vault: &str,
        file: &'a FileRequest,
    ) -> Result<Reservation<'a>, Status> {
        let id = file.file_id.as_str();
        let mut staging = self.staging.lock().unwrap();
        if staging.contains_key(id) {
            return Err(Status::CONFLICT);
        }
        let mut claims = self.claims.lock().unwrap();
        if let Some((handle, claim)) = claims.iter().find(|(_, claim)| claim.id == id) {
            let mut state = claim.state.try_lock().map_err(|_| Status::CONFLICT)?;
            if state.last.elapsed() < IDLE {
                if claim.vault != vault {
                    return Err(Status::CONFLICT);
                }
                if claim.len > file.limit() {
                    return Err(Status::PAYLOAD_TOO_LARGE);
                }
                state.last = Instant::now();
                return Ok(Reservation::Replay(claim.reply.clone()));
            }
            // The periodic sweep may not yet have removed this expired claim.
            remove(&self.private, handle)?;
            drop(state);
            let handle = handle.clone();
            claims.remove(&handle);
        }
        let slots = if file.onecli_large_video {
            1
        } else {
            ORDINARY_SLOTS
        };
        if staging
            .values()
            .filter(|&&large| large == file.onecli_large_video)
            .count()
            >= slots
        {
            return Err(Status::CONFLICT);
        }
        let stat = fs::fstatvfs(&self.root).map_err(|_| Status::INSUFFICIENT_STORAGE)?;
        if claims.len() + staging.len() >= 4096
            || stat.f_bavail.saturating_mul(stat.f_frsize) < file.limit()
            || stat.f_favail < 16
        {
            return Err(Status::INSUFFICIENT_STORAGE);
        }
        staging.insert(id.to_owned(), file.onecli_large_video);
        Ok(Reservation::Stage(Stage { store: self, id }))
    }

    pub(super) fn claim(
        &self,
        vault: &str,
        file: &FileRequest,
        token: &str,
        mut reply: Value,
    ) -> Result<Value, Status> {
        let path = reply["result"]
            .get_mut("file_path")
            .ok_or(Status::BAD_GATEWAY)?
            .take();
        let rel = path
            .as_str()
            .ok_or(Status::BAD_GATEWAY)?
            .strip_prefix(ROOT)
            .and_then(|p| p.strip_prefix('/'))
            .ok_or(Status::FORBIDDEN)?;
        let (bot, rest) = rel.split_once('/').ok_or(Status::FORBIDDEN)?;
        if (bot != token && bot != token.replace(':', "~"))
            || rest.split('/').any(|s| matches!(s, "" | "." | ".."))
        {
            return Err(Status::FORBIDDEN);
        }
        let (parent, name) = rel.rsplit_once('/').ok_or(Status::FORBIDDEN)?;
        let dir = beneath(&self.root, Path::new(parent), OFlags::DIRECTORY)?;
        let (_original, inode, len) = regular(&dir, Path::new(name))?;
        let handle = Uuid::new_v4().simple().to_string();
        reply["result"]["file_path"] = json!(format!("onecli/{handle}"));
        reply["result"]["file_size"] = json!(len);
        validate_reply(&reply, token)?;
        fs::renameat_with(&dir, name, &self.private, &handle, RenameFlags::NOREPLACE)
            .map_err(|_| Status::SERVICE_UNAVAILABLE)?;
        let claimed = regular(&self.private, Path::new(&handle));
        if !matches!(claimed, Ok((_, i, l)) if (i, l) == (inode, len)) {
            remove(&self.private, &handle)?;
            return Err(Status::FORBIDDEN);
        }
        if len > file.limit() {
            remove(&self.private, &handle)?;
            return Err(Status::PAYLOAD_TOO_LARGE);
        }
        let state = Arc::new(AsyncMutex::new(State {
            last: Instant::now(),
            complete: false,
            deleted: false,
        }));
        self.claims.lock().unwrap().insert(
            handle,
            Claim {
                vault: vault.into(),
                reply: reply.clone(),
                id: file.file_id.clone(),
                inode,
                len,
                state,
                reader: Weak::new(),
            },
        );
        Ok(reply)
    }

    pub(super) fn expire(&self) {
        self.claims.lock().unwrap().retain(|handle, claim| {
            if let Some(reader) = claim.reader.upgrade() {
                if let Ok(mut slot) = reader.try_lock() {
                    if slot
                        .as_ref()
                        .is_some_and(|r| r.state.last.elapsed() >= IDLE)
                    {
                        slot.take();
                    }
                }
            }
            let Ok(state) = claim.state.try_lock() else {
                return true;
            };
            state.last.elapsed() < IDLE
                || (!state.deleted && remove(&self.private, handle).is_err())
        });
        let staging = self.staging.lock().unwrap();
        if staging.is_empty() {
            if sweep(&self.root, false, 0).is_err() {
                tracing::warn!("Telegram orphan cleanup failed")
            }
        }
    }

    pub(super) fn access(&self, vault: &str, method: &Method, tail: &str) -> Result<Reply, Status> {
        let handle = tail.strip_prefix("onecli/").ok_or(Status::FORBIDDEN)?;
        if handle.len() != 32 || !handle.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Status::BAD_REQUEST);
        }
        let mut claims = self.claims.lock().unwrap();
        let claim = claims.get_mut(handle).ok_or(Status::NOT_FOUND)?;
        if claim.vault != vault {
            return Err(Status::FORBIDDEN);
        }
        let mut state = claim
            .state
            .clone()
            .try_lock_owned()
            .map_err(|_| Status::CONFLICT)?;
        if state.last.elapsed() >= IDLE {
            return Err(Status::NOT_FOUND);
        }
        if method == Method::DELETE {
            if !state.complete {
                return Err(Status::CONFLICT);
            }
            if !state.deleted {
                remove(&self.private, handle)?;
                state.deleted = true;
                state.last = Instant::now();
                claim.id.clear();
                claim.reply = Value::Null;
            }
            let mut reply = Response::new(Either::Left(Full::new(Bytes::new())));
            *reply.status_mut() = Status::NO_CONTENT;
            return Ok(reply);
        }
        if method != Method::GET {
            return Err(Status::METHOD_NOT_ALLOWED);
        }
        if state.deleted {
            return Err(Status::NOT_FOUND);
        }
        let (file, inode, len) = regular(&self.private, Path::new(handle))?;
        if inode != claim.inode || len != claim.len || len > MAX {
            return Err(Status::FORBIDDEN);
        }
        let permit = self
            .readers
            .clone()
            .try_acquire_owned()
            .map_err(|_| Status::TOO_MANY_REQUESTS)?;
        state.complete = len == 0;
        state.last = Instant::now();
        let reader = Arc::new(Mutex::new(Some(Reader {
            _permit: permit,
            file,
            left: len,
            state,
        })));
        claim.reader = Arc::downgrade(&reader);
        let stream: BodyStream = Box::pin(futures_util::stream::try_unfold(
            reader,
            |slot| async move {
                // Read one bounded tmpfs chunk without holding a lock across a
                // yield: HTTP may stop polling this body at any suspension point.
                let mut guard = slot.lock().unwrap();
                let reader = guard.as_mut().ok_or(BodyError::LocalFile)?;
                if reader.state.last.elapsed() >= IDLE {
                    return Err(BodyError::LocalFile);
                }
                if reader.left == 0 {
                    return Ok(None);
                }
                let mut buf = vec![0; reader.left.min(64 * 1024) as usize];
                reader
                    .file
                    .read_exact(&mut buf)
                    .map_err(|_| BodyError::LocalFile)?;
                reader.left -= buf.len() as u64;
                reader.state.complete = reader.left == 0;
                reader.state.last = Instant::now();
                drop(guard);
                Ok(Some((Frame::data(Bytes::from(buf)), slot)))
            },
        ));
        Ok(Response::builder()
            .header("content-length", len)
            .header("content-type", "application/octet-stream")
            .header("cache-control", "no-store")
            .body(Either::Right(StreamBody::new(stream)))
            .unwrap())
    }
}

// The body owns the slot. The sweeper can empty it while HTTP is backpressured.
struct Reader {
    _permit: tokio::sync::OwnedSemaphorePermit,
    file: File,
    left: u64,
    state: OwnedMutexGuard<State>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use std::{fs as disk, os::unix::fs::symlink, path::PathBuf};

    const TOKEN: &str = "42:fixture";
    const PATH: &str = "/var/lib/telegram/downloads/42:fixture/video/movie";
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
            disk::create_dir_all(dir.join("42:fixture/video")).unwrap();
            Self(dir)
        }
        fn movie(&self) -> PathBuf {
            self.0.join("42:fixture/video/movie")
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            disk::remove_dir_all(&self.0).unwrap()
        }
    }

    #[tokio::test]
    async fn polling_uses_the_private_client_and_suppresses_server_diagnostics() {
        use axum::{routing::post, Json, Router};
        use serde_json::json;
        let fixture = Fixture::new();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy =
            reqwest::Proxy::all(format!("http://{}", socket.local_addr().unwrap())).unwrap();
        let app = Router::new()
            .route(
                "/bot42:fixture/getUpdates",
                post(|| async {
                    Json(json!({"ok":true,"result":[{"update_id":17,"message":{"text":ROOT}}]}))
                }),
            )
            .route(
                "/bot42:fixture/sendMessage",
                post(|description: String| async move {
                    (
                        if description.starts_with("Forbidden: ") {
                            Status::FORBIDDEN
                        } else {
                            Status::BAD_REQUEST
                        },
                        Json(json!({"ok":false,"description":description})),
                    )
                }),
            )
            .route(
                "/bot42:fixture/sendPhoto",
                post(|| async {
                    (
                        Status::TOO_MANY_REQUESTS,
                        Json(json!({"ok":false,"description":PATH,"parameters":{"retry_after":5}})),
                    )
                }),
            )
            .route(
                "/bot42:fixture/getChat",
                post(|| async {
                    Json(json!({"ok":true,"result":[{"file_path":format!("{ROOT}/media")}]}))
                }),
            )
            .route(
                "/bot42:fixture/getMe",
                post(|| async { Json(json!({"ok":true,"result":PATH})) }),
            );
        let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let local = super::super::Local {
            id: "42".into(),
            files: Store::open(File::open(&fixture.0).unwrap()).unwrap(),
            client: reqwest::Client::builder()
                .pool_max_idle_per_host(0)
                .proxy(proxy)
                .build()
                .unwrap(),
        };
        let headers = hyper::HeaderMap::new();
        let call = |tail, body: &'static str| {
            local.send(
                super::super::Target {
                    file: false,
                    token: TOKEN,
                    tail,
                },
                "a",
                Method::POST,
                &headers,
                body.into(),
                || (),
            )
        };
        let poll = call("getUpdates", "{}").await.unwrap();
        assert_eq!(poll.status(), 200);
        let data = poll.into_body().collect().await.unwrap().to_bytes();
        let batch: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(batch["result"][0]["message"]["text"], ROOT);
        let mut reasons = Vec::new();
        for upstream in [
            "Bad Request: can't parse entities: Unsupported start tag 42:fixture",
            "Bad Request: message to be replied not found",
            "Bad Request: message is not modified: 42:fixture",
            "Bad Request: chat not found",
            "Forbidden: bot was blocked by the user",
            "Bad Request: unexpected diagnostic containing 42:fixture",
        ] {
            let reply = call("sendMessage", upstream).await.unwrap();
            let code = if upstream.starts_with("Forbidden: ") {
                403
            } else {
                400
            };
            assert_eq!(reply.status().as_u16(), code);
            let bytes = reply.into_body().collect().await.unwrap().to_bytes();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["ok"], false);
            assert_eq!(body["error_code"], code);
            reasons.push(body["description"].as_str().unwrap().to_owned());
        }
        assert_eq!(
            reasons,
            [
                "Bad Request: can't parse entities",
                "Bad Request: message to be replied not found",
                "Bad Request: message is not modified",
                "Bad Request: chat not found",
                "Forbidden: bot was blocked by the user",
                "Telegram rejected request",
            ]
        );
        let failure = call("sendPhoto", "{}").await.unwrap();
        assert_eq!(failure.status(), 429);
        let data = failure.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert!(!body.to_string().contains(TOKEN));
        assert_eq!(body["parameters"]["retry_after"], 5);
        assert!(matches!(
            call("getChat", "{}").await,
            Err(Status::BAD_GATEWAY)
        ));
        assert!(matches!(
            call("getMe", "{}").await,
            Err(Status::BAD_GATEWAY)
        ));
        task.abort();
        let _ = task.await;
        assert!(matches!(
            call("getUpdates", "{}").await,
            Err(Status::SERVICE_UNAVAILABLE)
        ));
    }

    #[tokio::test]
    async fn ordinary_files_finish_during_large_get_file_then_video_replays_and_acks() {
        use axum::{routing::post, Json, Router};
        use serde_json::json;
        let fixture = Fixture::new();
        let files = Store::open(File::open(&fixture.0).unwrap()).unwrap();
        let bytes = vec![73u8; 21 * 1024 * 1024];
        disk::write(fixture.movie(), &bytes).unwrap();
        for id in ["photo", "document"] {
            disk::write(fixture.movie().with_file_name(id), id.as_bytes()).unwrap();
        }
        File::create(fixture.movie().with_file_name("oversize"))
            .unwrap()
            .set_len(ORDINARY_MAX + 1)
            .unwrap();
        // A test-only HTTP proxy captures the private client's request.
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy =
            reqwest::Proxy::all(format!("http://{}", socket.local_addr().unwrap())).unwrap();
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let both_ordinary = Arc::new(tokio::sync::Barrier::new(2));
        let app = Router::new().route(
            "/bot42:fixture/getFile",
            post({
                let started = started.clone();
                let release = release.clone();
                move |Json(body): Json<Value>| {
                    let (started, release, both) = (started.clone(), release.clone(), both_ordinary.clone());
                    async move {
                        let id = body["file_id"].as_str().unwrap();
                        assert_eq!(body["onecli_large_video"], id == "movie");
                        match id {
                            "movie" => {
                                started.notify_one();
                                release.notified().await;
                            }
                            "photo" | "document" => { both.wait().await; }
                            "oversize" => {}
                            _ => panic!("unexpected fixture"),
                        }
                        Json(json!({"ok":true,"result":{"file_id":format!("canonical-{id}"),"file_unique_id":id,
                            "file_path":format!("{ROOT}/{TOKEN}/video/{id}")}}))
                    }
                }
            }),
        );
        let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let local = super::super::Local {
            id: "42".into(),
            files,
            client: reqwest::Client::builder()
                .pool_max_idle_per_host(0)
                .proxy(proxy)
                .build()
                .unwrap(),
        };
        let headers = hyper::HeaderMap::new();
        let request = |vault, id: &str, large| {
            local.send(
                super::super::Target {
                    file: false,
                    token: TOKEN,
                    tail: "getFile",
                },
                vault,
                Method::POST,
                &headers,
                if large {
                    json!({"file_id":id, "onecli_large_video":true})
                } else {
                    json!({"file_id":id})
                }
                .to_string()
                .into(),
                || (),
            )
        };
        let get_file = |vault| request(vault, "movie", true);
        let store = &local.files;
        let ordinary = |id: &'static str| async move {
            let response = request("b", id, false).await.unwrap();
            let data = response.into_body().collect().await.unwrap().to_bytes();
            let reply: Value = serde_json::from_slice(&data).unwrap();
            let path = reply["result"]["file_path"].as_str().unwrap();
            let bytes = store
                .access("b", &Method::GET, path)
                .unwrap()
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes();
            assert_eq!(&bytes[..], id.as_bytes());
            assert_eq!(
                store.access("b", &Method::DELETE, path).unwrap().status(),
                204
            );
        };
        let foreground = async {
            started.notified().await;
            assert!(matches!(
                request("b", "movie", false).await,
                Err(Status::CONFLICT)
            ));
            assert!(matches!(
                request("a", "next-video", true).await,
                Err(Status::CONFLICT)
            ));
            tokio::join!(ordinary("photo"), ordinary("document"));
            assert!(matches!(
                request("b", "oversize", false).await,
                Err(Status::PAYLOAD_TOO_LARGE)
            ));
            assert!(!fixture.movie().with_file_name("oversize").exists());
            release.notify_one();
        };
        let (reply, ()) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(get_file("a"), foreground)
        })
        .await
        .unwrap();
        let reply = reply.unwrap();
        assert!(matches!(
            request("a", "movie", false).await,
            Err(Status::PAYLOAD_TOO_LARGE)
        ));
        task.abort();
        let _ = task.await;
        let data = reply.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert!(!body.to_string().contains(TOKEN));
        let path = body["result"]["file_path"].as_str().unwrap();
        assert!(path.starts_with("onecli/"));
        assert_eq!(body["result"]["file_size"], bytes.len());
        assert!(!fixture.movie().exists());
        assert!(matches!(get_file("b").await, Err(Status::CONFLICT)));
        let get = || store.access("a", &Method::GET, path);
        let ack = || store.access("a", &Method::DELETE, path);
        assert!(matches!(
            store.access("b", &Method::GET, path),
            Err(Status::FORBIDDEN)
        ));
        assert!(matches!(ack(), Err(Status::CONFLICT)));
        let mut partial = get().unwrap().into_body();
        assert!(
            partial
                .frame()
                .await
                .unwrap()
                .unwrap()
                .data_ref()
                .unwrap()
                .len()
                <= 65536
        );
        assert!(matches!(get(), Err(Status::CONFLICT)));
        assert!(matches!(ack(), Err(Status::CONFLICT)));
        assert!(matches!(get_file("a").await, Err(Status::CONFLICT)));
        store.expire();
        drop(partial);
        assert!(matches!(ack(), Err(Status::CONFLICT)));
        // A restarted client has the journaled file ID, but has lost its handle.
        let replay = get_file("a").await.unwrap();
        let data = replay.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&data).unwrap(),
            body
        );
        let retry = get().unwrap();
        assert_eq!(retry.headers()["content-length"], bytes.len().to_string());
        assert_eq!(retry.into_body().collect().await.unwrap().to_bytes(), bytes);
        // Restart can also occur after the copy and before DELETE.
        let replay = get_file("a").await.unwrap();
        let data = replay.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&data).unwrap(),
            body
        );
        // A fresh download at the original path must survive the ack.
        disk::write(fixture.movie(), b"next").unwrap();
        for _ in 0..2 {
            assert_eq!(ack().unwrap().status(), Status::NO_CONTENT)
        }
        assert!(matches!(get(), Err(Status::NOT_FOUND)));
        assert!(matches!(
            get_file("a").await,
            Err(Status::SERVICE_UNAVAILABLE)
        ));
        assert_eq!(disk::read(fixture.movie()).unwrap(), b"next");
        assert_eq!(disk::read_dir(fixture.0.join(PRIVATE)).unwrap().count(), 0);
    }

    fn claim_file(store: &Store, id: &str, path: &str) -> Result<String, Status> {
        let reply = store.claim(
            "a",
            &FileRequest {
                file_id: id.into(),
                onecli_large_video: false,
            },
            TOKEN,
            json!({"result":{"file_path":path}}),
        )?;
        Ok(reply["result"]["file_path"]
            .as_str()
            .unwrap()
            .strip_prefix("onecli/")
            .unwrap()
            .into())
    }

    #[tokio::test]
    async fn truncated_file_aborts_stream_and_cannot_be_acknowledged() {
        let fixture = Fixture::new();
        let store = Store::open(File::open(&fixture.0).unwrap()).unwrap();
        disk::write(fixture.movie(), b"original").unwrap();
        let key = claim_file(&store, "movie", PATH).unwrap();
        let path = format!("onecli/{key}");
        let reader = store.access("a", &Method::GET, &path).unwrap();
        disk::write(fixture.0.join(PRIVATE).join(key), b"short").unwrap();
        assert!(reader.into_body().collect().await.is_err());
        assert!(matches!(
            store.access("a", &Method::DELETE, &path),
            Err(Status::CONFLICT)
        ));
    }

    #[test]
    fn reject_unsafe_files_and_discard_oversize() {
        let fixture = Fixture::new();
        let store = Store::open(File::open(&fixture.0).unwrap()).unwrap();
        let claim = |p: &str| claim_file(&store, "movie", p);
        let movie = fixture.movie();
        let other = fixture.0.join("other");
        disk::write(&other, b"x").unwrap();
        symlink(&other, &movie).unwrap();
        assert!(matches!(claim(PATH), Err(Status::FORBIDDEN)));
        disk::remove_file(&movie).unwrap();
        disk::hard_link(&other, &movie).unwrap();
        assert!(matches!(claim(PATH), Err(Status::FORBIDDEN)));
        disk::remove_file(&movie).unwrap();
        File::create(&movie).unwrap().set_len(MAX + 1).unwrap();
        assert!(matches!(claim(PATH), Err(Status::PAYLOAD_TOO_LARGE)));
        assert!(!movie.exists());
        assert!(matches!(
            claim(&format!("{ROOT}/{TOKEN}/../other")),
            Err(Status::FORBIDDEN)
        ));
        assert!(matches!(
            claim(&format!("{ROOT}/other/x")),
            Err(Status::FORBIDDEN)
        ));
        assert!(matches!(
            store.access("a", &Method::GET, "onecli/../other"),
            Err(Status::BAD_REQUEST)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn idle_reader_expires_while_another_progresses() {
        let fixture = Fixture::new();
        let store = Store::open(File::open(&fixture.0).unwrap()).unwrap();
        let open = |id: &str| {
            disk::write(fixture.movie(), vec![1u8; 128 * 1024]).unwrap();
            let key = claim_file(&store, id, PATH).unwrap();
            let reader = store
                .access("a", &Method::GET, &format!("onecli/{key}"))
                .unwrap();
            (fixture.0.join(PRIVATE).join(key), reader.into_body())
        };
        let (idle_path, mut idle) = open("idle");
        let (moving_path, mut moving) = open("moving");
        tokio::time::advance(IDLE / 2).await;
        assert!(moving.frame().await.unwrap().is_ok());
        tokio::time::advance(IDLE / 2).await;
        store.expire();
        assert!(!idle_path.exists());
        assert!(moving_path.exists());
        assert_eq!(store.readers.available_permits(), 3);
        assert!(idle.frame().await.unwrap().is_err());
        assert!(moving.frame().await.unwrap().is_ok());
    }

    #[test]
    fn idle_and_restart_sweep() {
        let fixture = Fixture::new();
        let store = Store::open(File::open(&fixture.0).unwrap()).unwrap();
        disk::write(fixture.movie(), b"x").unwrap();
        let key = claim_file(&store, "movie", PATH).unwrap();
        let path = format!("onecli/{key}");
        let reader = store.access("a", &Method::GET, &path).unwrap();
        assert!(Store::open(File::open(&fixture.0).unwrap()).is_err());
        store.expire();
        assert!(fixture.0.join(PRIVATE).join(&key).exists());
        drop(reader);
        store.claims.lock().unwrap()[&key]
            .state
            .try_lock()
            .unwrap()
            .last -= IDLE;
        store.expire();
        assert!(!fixture.0.join(PRIVATE).join(&key).exists());
        disk::write(fixture.movie(), b"x").unwrap();
        drop(store);
        Store::open(File::open(&fixture.0).unwrap()).unwrap();
        assert!(!fixture.movie().exists());
    }
}
