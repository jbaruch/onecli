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

Reserve `172.30.251.0/29` for the private network. Only the server and gateway
join it. The listener binds only to `172.30.251.2:8081`. The private client
pins that address for `telegram-bot-api`, disables redirects and ignores
environment proxies. Ordinary egress denies the address even under a private
CIDR allowance. A local outage returns 503. There is no hosted retry.

Keep the session volume private to UID 10001. Exclude both Telegram volumes
from ordinary backups because their names below the mount can contain bot
tokens. Only downloads are shared with the gateway via GID 10001. The shared
tmpfs has a 4 GiB ceiling and 8,192 inodes. Budget RAM for its contents.
The handler reserves room for a full 2,000,000,000-byte download before
staging one file at a time and allows four simultaneous readers across files.
It needs Linux openat2 and one gateway process per mount.

## Client contract

1. Call `getFile` with a JSON, form or query `file_id`. A successful response
   has the actual length and `file_path` set to `onecli/<handle>`. A busy
   staging slot or outstanding claim for the same ID returns 409. Oversize
   files return 413 and insufficient space returns 507.
2. GET `/file/bot<ID>:onecli-managed/onecli/<handle>` on the same authenticated
   route. Verify the exact Content-Length and save the bytes. A second reader
   of that handle gets 409. If the transfer breaks, discard the partial copy
   and retry the GET from the start.
3. DELETE the same URL only after saving. An early acknowledgment returns
   409. Success unlinks the claim and returns 204. A repeat returns 204 while
   the acknowledgment is retained. Handles belong to the requesting vault
   and configured bot. Every request must still pass policy and injection.
4. Idle claims and acknowledgments expire after 15 minutes. A sweep runs
   every 30 seconds. Gateway restart invalidates handles and clears orphaned
   downloads. Request a fresh handle after a 404.

## Cutover gate

Keep production hosted until NanoClaw supports this contract and a test bot
has passed a real transfer above 20 MiB. Pause all receiving-bot callers,
including Main, the host poller and Eufy. Drain claims, save the polling
offset and confirm hosted `logOut` before enabling the route. Check local
`getMe`, file delivery and polling before resuming. For rollback, pause and
drain again, confirm local `logOut`, disable the route and wait at least ten
minutes before logging in on the hosted service. Reconcile an ambiguous
logout before switching. Never run both logins to test availability.
