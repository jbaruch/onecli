# Local Telegram downloads

This Linux-only route is off by default. It moves one receiving bot across all
its existing vault grants. A session still calls `https://api.telegram.org`
through OneCLI with its numeric bot ID and the `:onecli-managed` placeholder.
The other bots keep using Telegram's hosted API. No caller gets a new grant.

## Operator setup

Build both images from this revision. The Telegram build applies
`docker/telegram.patch` to the pinned sources. It disables local file inputs
where Telegram resolves them, including nested multipart fields, limits
download size and grants the shared group access under the download mount.
An unmodified local server would accept server-side paths from clients.
Keep multipart byte uploads enabled.

The `telegram` profile starts only the server. It reads its app credentials
inside OneCLI. The additional `docker/docker-compose.telegram.yml` overlay
connects the gateway and sets `ONECLI_TELEGRAM_LOCAL_BOT_ID` from the
operator's **numeric** `TELEGRAM_BOT_ID`. Never put Telegram credentials in
Compose or a client. To validate the combined source configuration without
starting anything, use the installation's existing Compose environment and run

```sh
docker compose -f docker/docker-compose.yml -f docker/docker-compose.build.yml \
  -f docker/docker-compose.telegram.yml --profile telegram config --quiet
```

Before hosted `logOut`, check the receiving bot's existing grant on
`api.telegram.org`. The stock Telegram Bot preset rewrites only method paths
starting with `/bot`. File GET and DELETE also need injection on `/file/bot`.
Use regex injection on the same vaulted secret in place of `pathTemplate`:

| Setting           | Value                               |
| ----------------- | ----------------------------------- |
| `pathRegex`       | `^(/file)?/bot<ID>:onecli-managed/` |
| `pathReplacement` | `$1/bot{value}/`                    |

Replace `<ID>` with the receiving bot's numeric ID. Confirm policy permits
the method call and the file GET and DELETE for the consuming session. Run
the transfer rehearsal below with the equivalent grant on the test bot.

Reserve `172.30.251.0/29` for the private network. Only the server and gateway
join it. The listener binds only to `172.30.251.2:8081`. The private client
pins that address for `telegram-bot-api`, disables redirects and ignores
environment proxies. Ordinary egress denies the address even under a private
CIDR allowance. A local outage returns 503. There is no hosted retry.

Keep the session volume private to UID 10001. Exclude both Telegram volumes
from ordinary backups because their names below the mount can contain bot
tokens. Only downloads are shared with the gateway via GID 10001. The shared
tmpfs has a 4 GiB ceiling and 8,192 inodes. Budget RAM for its contents.
One marked video (up to 2,000,000,000 bytes) and two ordinary files (up to
20 MiB each) can stage concurrently. The Bot API checks free space for all active downloads’ remaining
bytes, including the final TDLib part, before admitting another request. Up to four readers can stream claimed files at once.
It needs Linux openat2 and one gateway process per mount.

## Client contract

1. Call `getFile` with a JSON, form or query `file_id`. Mark a large video
   with `onecli_large_video: true`. Unmarked requests use the ordinary limit,
   including when Telegram omits the size. A successful response
   has the actual length and `file_path` set to `onecli/<handle>`. After a
   client restart, repeat `getFile` with the same ID and vault to recover
   the unacknowledged handle and read the staged bytes from the start. A busy
   staging slot, an active reader of that claim, or a claim owned by another
   vault returns 409. Oversize files return 413 and insufficient space returns 507.
2. GET `/file/bot<ID>:onecli-managed/onecli/<handle>` on the same authenticated
   route. Verify the exact Content-Length and save the bytes. A second reader
   of that handle gets 409. If the transfer breaks, discard the partial copy
   and retry the GET from the start.
3. DELETE the same URL only after saving. An early acknowledgment returns 409. Success unlinks the claim and returns 204. A repeat returns 204 while
   the acknowledgment is retained. Handles belong to the requesting vault
   and configured bot. Every request must still pass policy and injection.
4. Idle claims and acknowledgments expire after 15 minutes. A sweep runs
   every 30 seconds. Gateway restart invalidates handles and clears orphaned
   downloads. Request a fresh handle after a 404.

A poll containing the actual bot token in chat text returns 502 while that update
is pending. The gateway withholds the batch to keep the token inside OneCLI.
Treat a token posted in chat as exposed and rotate it in the vault.

## Cutover gate

Keep production hosted until NanoClaw supports this contract and a test bot
has passed a real transfer above 20 MiB. Pause all receiving-bot callers,
including Main, the host poller and Eufy. Drain claims, save the polling
offset and confirm hosted `logOut` before enabling the route. Check local
`getMe`, file delivery and polling before resuming. For rollback, pause and
drain again, confirm local `logOut`, disable the route and wait at least ten
minutes before logging in on the hosted service. Reconcile an ambiguous
logout before switching. Never run both logins to test availability.

## Test a transfer through OneCLI before cutover

Use a disposable stack and a dedicated test bot already logged in locally.
Pause its poller and choose two distinct uncached videos above 20 MiB with known
SHA-256 digests. Run the check in the dedicated bot's existing OneCLI session
with its Telegram grant. Use a Node release that supports `--use-env-proxy`.
The fixture contains only the numeric bot ID, file IDs and expected digests.

```sh
onecli exec -- node --use-env-proxy scripts/telegram-transfer-check.mjs <<'JSON'
{
  "bot_id": "123456789",
  "files": [
    { "file_id": "<first file ID>", "sha256": "<first SHA-256>" },
    { "file_id": "<second file ID>", "sha256": "<second SHA-256>" }
  ]
}
JSON
```

The check requests both files through the gateway, expects a 409 for one and
streams the other from its opaque handle. It checks length and digest before
acknowledging, retries the busy file, then checks polling with no offset.
The gateway reads the media under its normal UID and shared group. A 409 here
verifies the client-visible limit. The gateway can return it before the
request reaches TDLib, so this check cannot isolate the server's own limit.
Before switching the receiving bot, run NanoClaw against this test stack with
`TELEGRAM_LOCAL_DOWNLOADS=true`. Send Main a video larger than 20 MiB with
distinct spoken phrases before and after 5:00. Confirm Main gets the early
phrase in the transcript, the five-minute cutoff notice, and a subsequent
message sent to the test bot. The late phrase should be absent. Dispose of
the test stack and its volumes after the rehearsal.

## Image maintenance

The weekly Docker rule in `.github/dependabot.yml` targets `base/mini-v3.4.0`
to renew the Alpine base shared by the Telegram builder and runtime. To activate
it on the fork, include the rule on the default branch and enable Dependabot
version updates. Until then, compare the pin with
`docker buildx imagetools inspect alpine:3.24` at each weekly rebuild.
Check new tdlib/telegram-bot-api releases weekly and on relevant advisories.
Renew the Bot API commit in a focused change, inspect its TDLib submodule and
reapply the patch. Rebuild with `--pull --no-cache` weekly so Alpine package
fixes reach the image even when the source revision stays the same.

The Telegram builder adds clang, cmake, g++, git, gperf, linux-headers, make,
openssl-dev and zlib-dev. The server adds ca-certificates, libstdc++, libssl3,
libcrypto3, zlib and netcat-openbsd. At each rebuild, run
`scripts/scan-telegram-images.sh IMAGE` against the newly built runtime. It
uses Trivy to scan the pinned Alpine base and the installed runtime packages.
Inspect the complete resolved package versions with `docker run --rm --entrypoint apk IMAGE list --installed`.
Repeat the transfer check after updates.
