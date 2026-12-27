# Local Telegram Bot API routing and file streaming

**Proposed, off by default.** Under the [owner's decision](https://github.com/jbaruch/nanoclaw/issues/1951#issuecomment-7993892026),
OneCLI owns downloads. NanoClaw keeps calling `https://api.telegram.org`
through its authenticated proxy. For every chat a local bot serves, the
gateway returns file bytes without exposing a filesystem path or mount.

Production runs v3.4 from `base/mini-v3.4.0`. Use the identity-named
vaults and agent sessions from [NanoClaw #1992](https://github.com/jbaruch/nanoclaw/pull/1992).

## Route every call for the main bot together

Only the main bot (`TELEGRAM_BOT_ID`, 8460672283) receives files. Move it
to the official [telegram-bot-api](https://github.com/tdlib/telegram-bot-api)
with `--local` to lift the hosted 20 MB download limit. Leave all six
send-only pool bots hosted, including calls from the same host session.

The host, Main agents and Eufy share the main bot. A hosted call from any
one of them could log it back into the cloud and
[put update delivery at risk](https://github.com/tdlib/telegram-bot-api#moving-a-bot-to-a-local-server).
Telegram ties each file ID to the receiving bot. Main's calls
and Eufy's sends therefore depend on the local server too.

Apply normal vault policy first. Require the exact HTTPS host
`api.telegram.org` on port 443 and a granted `/bot<ID>:onecli-managed/<method>`.
Use one routing setting per authorized bot ID for every vault that grants
it, including `nanoclaw-host-telegram`, `nanoclaw-main` and `eufy-time-lapse`.
For the moved bot, inject its vaulted token and forward all methods,
including polling and sends, to the configured private listener. Keep
general proxy access to that listener blocked. Reject local-path and
`file:` uploads. Reject `setWebhook` case-insensitively with `403` before
forwarding. NanoClaw polls, and local webhooks would bypass the proxy's
destination checks. If the local service is unavailable, return `503` and
alert NanoClaw. Never retry against the cloud.

## OneCLI owns the server

Build the server from a pinned source commit and publish no port.
Use a private, quota-limited OneCLI volume at `/var/lib/telegram` (`--dir`)
to preserve session state across restarts. Put `--files-dir` under
`downloads/` so the gateway can stream and delete files separately.
Limit concurrent downloads and probe the
listener and volume for readiness.

Only the OneCLI launcher resolves the app credentials into the server's
clean environment as `TELEGRAM_API_ID` and `TELEGRAM_API_HASH`. The launcher must
never expose them through an API, listener, shell, command line, Compose
variable or file. Suppress raw server output, URLs, bodies and paths in
logs, traces and request history. Audit lifecycle, route, status and byte counts only.

## Open owner decisions

### Q1. Telegram app credentials

The owner needs to create an app at [my.telegram.org](https://my.telegram.org/)
and store its `api_id` and `api_hash` for server startup. The launcher
needs agreed service names to find them. We recommend two services in
`nanoclaw-host-telegram` named `Telegram api_id` and `Telegram api_hash`,
both scoped to `telegram-app.invalid` to prevent web injection. The owner
can specify different names before implementation.

### Q2. Where should telegram-bot-api run?

The [original launcher plan](https://github.com/jbaruch/nanoclaw/issues/1951#issuecomment-7681783089)
calls for a child with dropped privileges. The gateway already runs as
`onecli` with all capabilities dropped and `no-new-privileges`. A child
would share access to the CA private key in `/app/data` and could read the
gateway's vault key unless its environment is protected.

- **Dedicated container (recommended).** A second OneCLI Compose service
  runs the gateway image in launch mode under a separate user with its
  own volume and no CA mount. The launcher reads both values from the
  vault, then replaces itself with telegram-bot-api, passing only those
  credentials. Docker handles restarts and health checks. This changes
  the loopback requirement to a listener on the private OneCLI network
  only. The gateway also mounts the volume to serve downloads. The new
  container's Docker configuration carries the vault key and database
  address. Verify whether launch mode can reuse the gateway's secret reader.
- **Same-user gateway child.** Keep loopback and gateway supervision.
  Hide the gateway's environment and memory, give the child a clean
  environment and restrict file access with Landlock. Support under the
  VM's Docker configuration is unverified. A compromise would occur
  inside the vault container.
- **Separate-user gateway child.** Keep loopback and start the gateway
  container as root with `SETUID` and `SETGID` to switch users. This
  isolates the users but adds privileges to the vault container, so
  we advise against it.

### Q3. How much video should Whisper transcribe?

The proposed 2,000 MB cap allows videos about 100 times larger than the
hosted limit. A single video could require hours of paid Whisper
transcription. We recommend keeping the
[full-video policy](https://github.com/jbaruch/nanoclaw/issues/1950) with no new
time cap. Stop submitting ten-minute chunks once the 60,000-character
transcript is full, since later text is discarded.
Alternatively, the owner can set a minutes-per-video limit and accept
shorter transcripts.

## File contract

1. Intercept local [getFile](https://core.telegram.org/bots/api#getfile).
   Its absolute `file_path` can contain the token. Telegram returns the
   same path to concurrent callers, so serialize getFile and the claim per
   bot and file ID. While a claim is outstanding, return `409` without
   forwarding. The caller retries getFile after acknowledgment or expiry
   releases it. Accept only a regular file in this bot's download subtree.
   Resolve relative to an open directory descriptor with `openat2`
   beneath-only, no symlinks or mount crossings.
   Reject traversal and hard links. Atomically claim the file in a private
   directory under `--dir` and verify its device and inode before serving it.
   Return `file_path: onecli/<random-handle>` bound to the vault and bot.
2. `GET /file/bot<ID>:onecli-managed/onecli/<handle>` on the same proxy
   route accepts only the handle. Recheck identity, bot and grant on every
   GET and DELETE. Reject all other local file paths.
   Serve one reader at a time with `200`, `application/octet-stream`,
   `Content-Length` and `Cache-Control: no-store`. Stream bounded chunks
   with backpressure. Enforce **2,000,000,000 bytes** on the open file
   and while streaming. Discard oversized downloads. This is OneCLI's
   limit on otherwise [uncapped local downloads](https://core.telegram.org/bots/api#using-a-local-bot-api-server).
3. After verifying the byte count and saving the file, NanoClaw sends
   `DELETE` to the same URL. Require a completed GET, unlink the claimed
   file and return `204`. Repeated acknowledgments return `204` while
   recorded. After headers, signal failure by aborting the stream. NanoClaw
   discards partial output and retries GET. Delete abandoned files after
   15 minutes idle and sweep orphans on restart. Never sweep session state.

Reserve these handle URLs inside the gateway, even when disabled. Never
forward them upstream. Return fixed errors without paths or secrets.

| Status | Meaning                                      |
| ------ | -------------------------------------------- |
| 400    | Malformed handle or request                  |
| 403    | Wrong identity, missing grant or unsafe path |
| 404    | Unknown, missing or expired file             |
| 407    | Proxy authentication required                |
| 409    | Claim or reader active, or ack too early     |
| 413    | File over the cap                            |
| 502    | Invalid server response                      |
| 503    | Local service unavailable                    |
| 507    | Storage quota exhausted                      |

## Move and rollback

Ship OneCLI first. NanoClaw then adds both scripts and the
`docs/OPERATIONS.md` runbook. Use the existing host session, proxy and CA
for the main bot only. Before either move, inventory all its clients and
pause polling, sends and heartbeat across all vaults, including
Main and Eufy. Drain downloads and preserve the update offset. Require
all clients to use the gateway before resuming. Leave pool traffic running.

- **Move.** Probe the local listener without a bot login. With hosted
  routing still active, call [logOut](https://core.telegram.org/bots/api#logout)
  once and require success. Switch the main bot to local once for all
  vaults, verify `getMe` matches its ID and test a download through
  acknowledgment. Resume polling and check update delivery before
  resuming other traffic.
- **Rollback.** Call `logOut` through the local route and confirm success.
  Keep clients paused and switch the main bot back across all vaults.
  Wait at least ten minutes before cloud login. Verify hosted `getMe` and
  update delivery, then resume. On uncertain logout, stop and reconcile
  before switching.

NanoClaw must replace whole-file buffering with a bounded stream and raise
the cap only when `getFile` returns a OneCLI handle. Keep the hosted
20 MB limit and [video digest](https://github.com/jbaruch/nanoclaw/issues/1950) “too large”
notice on hosted routes, including after rollback. Keep the temporary
disk copy only while ffmpeg needs it for the digest, then delete it.
