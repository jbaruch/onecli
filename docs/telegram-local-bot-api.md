# Local Telegram Bot API routing and file streaming

**Proposed, off by default.** Under the [owner's decision](https://github.com/jbaruch/nanoclaw/issues/1951#issuecomment-7993892026),
OneCLI owns downloads. NanoClaw keeps calling `https://api.telegram.org`
through its authenticated proxy. For every chat a local bot serves, the
gateway returns file bytes without exposing a filesystem path or mount.

Target **v3.4** on `base/mini-v3.4.0`, where [the fork rebase](https://github.com/jbaruch/onecli/pull/39)
landed. [#1954](https://github.com/jbaruch/nanoclaw/issues/1954) puts this
after the upgrade. [NanoClaw #1992](https://github.com/jbaruch/nanoclaw/pull/1992)
uses identity-named vaults and agent sessions, replacing v2 grants. Its
isolated rehearsal passed. Wait for production cutover before enabling this.
There is no v2 backport to `main` or the running v2.14 deployment.

## OneCLI owns the server

The [gateway launcher](https://github.com/jbaruch/nanoclaw/issues/1951#issuecomment-7681783089)
supervises the official [telegram-bot-api](https://github.com/tdlib/telegram-bot-api)
as an unprivileged child in OneCLI's Compose `gateway` container. Pin the
artifact by digest, launch directly with `--local`, bind HTTP to
`127.0.0.1:8081` only and publish no server port. Give it a private,
quota-limited volume at `/var/lib/telegram` (`--dir`), with `--files-dir`
under `downloads/`, separate from session state. Only this container mounts it.
Limit concurrent downloads and probe the listener and volume for readiness.

The owner creates an app at [my.telegram.org](https://my.telegram.org/)
and stores `api_id` and `api_hash` in the OneCLI vault. Only the launcher
resolves them into the child's clean process environment as
`TELEGRAM_API_ID` and `TELEGRAM_API_HASH`. The gateway injects the vaulted
bot token into the outbound HTTP path per request. No reveal API, shell,
secret arguments, Compose variables or env files. Suppress raw child output,
URLs, bodies and paths in logs, traces and request history. Audit lifecycle,
route, status and byte counts only.

## Route by authenticated identity

Apply normal vault policy first. Match the session's vault ID to the
configured ID for `nanoclaw-host-telegram`, the exact HTTPS host
`api.telegram.org` on port 443 and a granted `/bot<ID>:onecli-managed/<method>`.
For a bot switched to local mode, replace the placeholder with its token
and send directly to the fixed loopback listener. Keep general proxy
access to loopback blocked. Reject local-path and `file:` uploads.
Reject `setWebhook`, matched case-insensitively like Telegram, with `403`
before forwarding. NanoClaw polls, and local-mode webhooks would connect
from inside the gateway, outside the proxy's destination checks.
Other identities and hosted bots retain their existing policy and routing.
If the child fails readiness, report `503` and alert NanoClaw. Never retry
against the cloud.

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
for each main and pool bot. Pause polling, sends and heartbeat, drain
downloads and preserve the update offset before either move. Keep other
clients of that bot off the hosted API throughout local operation.
Bot 8460672283 is also granted to eufy-time-lapse: before `logOut`, the move
script flags it so the operator keeps it hosted or pauses Eufy throughout.

- **Move.** Probe the local listener without a bot login. With hosted
  routing still active, call [logOut](https://core.telegram.org/bots/api#logout)
  once and require success. Switch the bot to local, verify `getMe` matches
  its ID and test a download through acknowledgment. Resume polling and
  check update delivery before resuming other traffic.
- **Rollback.** Call `logOut` through the local route and confirm success.
  Keep clients paused, disable local routing and wait at least ten minutes
  before cloud login. Verify hosted `getMe` and update delivery, then
  resume. On uncertain logout, stop and reconcile before switching.

NanoClaw must replace whole-file buffering with a bounded stream and raise
the cap only for verified local bots. Keep the hosted 20 MB limit and
[video digest](https://github.com/jbaruch/nanoclaw/issues/1950) “too large”
notice on hosted routes, including after rollback.
