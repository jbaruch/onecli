# Native Trakt token renewal

The Trakt connection imports an existing authorized access/refresh token pair and its OAuth client, including the exact redirect URI registered for that application. Import validates the bearer with a read-only account request. It does not spend the refresh token. The API seals the OAuth client, exact callback URI, token pair and verified account UUID together in the connection. Each import accepts only the five declared credential fields.

The imported bearer has no trustworthy mint timestamp, so its stored expiry is zero. The first gateway request renews it through the normal cross-instance refresh lock and encrypted token-pair persistence. Import pins the Trakt user UUID. The gateway checks each renewed bearer against that UUID before promoting or using it. Migrate the deployed connection if it predates UUID binding. Apply the `trakt_rotations` migration before starting the gateway. Include this table and the encryption keys in backups. The gateway reserves the spend with a wrapped key, journals the encrypted replacement pair in a separate synchronous commit, and removes it only when promotion commits. A later request retries verification and promotion without another exchange. A crash or lost response before the journal write can leave a reservation with no pair. Never delete the reservation to replay a possibly spent token. Reauthorize with a fresh pair if the outcome is unknown or the pending bearer has expired. Further renewals use the provider's returned lifetime. The connection stores `redirect_uri`; Trakt JSON refresh requests include it unchanged, as required by the [current token contract](https://developer.trakt.tv/?operation=postOauthToken&section=reference). Do not guess it or substitute a new callback when importing an existing grant. Agents receive the API response, not the credentials. Injection is confined to `api.trakt.tv` and supplies the bearer, client ID and API version.

## Cutover from an existing refresher

1. Verify the imported account identity before changing grants. Keep the existing encrypted OneCLI database backup and the current bridge configuration available privately.
2. Pause the old refresher before the first request using the native connection. Trakt rotates refresh tokens; two refresh owners must not run together.
3. Grant the native connection to the intended agent and verify a read-only request after the forced initial refresh. Check that the new encrypted credentials persisted, then verify another request reuses that pair.
4. Retire the generic bearer injection and the old renewal cron only after those checks. Preserve unrelated grants and cron entries.

After native renewal, the old bridge's refresh token is stale. Restoring an old token file is not a rollback; any recovery must use the latest stored pair. Never print token responses or put credentials in process arguments, source files or agent environments.

## Maintaining the HTTP identity

Trakt's edge rejects a bare HTTP-client user agent on its OAuth endpoint. The API import and gateway refresh use matching `TRAKT_USER_AGENT` constants in `packages/api/src/apps/trakt.ts` and `apps/gateway/crates/apps/src/lib.rs`. The Trakt integration maintainer checks [Chromium Stable](https://chromiumdash.appspot.com/fetch_releases?channel=Stable&platform=Mac&num=1) monthly, updates both values together and verifies an actual refresh. Only Trakt receives the user-agent override. Trakt OAuth refresh requests refuse redirects to keep client credentials and rotating refresh tokens on the configured endpoint.

## Replacement

Reimport a valid pair into the same scope. The verified account UUID selects the existing connection and preserves its ID and grants, even after a username change. Check those grants before reimporting. A different account gets a new ID. Resolve duplicate or cross-vault ownership in the organization before importing. Never reuse a grant across organizations.

## One-time migration

During a planned offline upgrade, stop all writers and refreshers for the legacy connection. Back up the encrypted database. Run the migration against the upgraded database with the OSS deployment's `DATABASE_URL` and `SECRET_ENCRYPTION_KEY` set privately in the environment. Pass the existing Trakt connection ID.

```sh
pnpm --filter @onecli/api exec tsx scripts/migrate-trakt-connection.ts CONNECTION_ID
```

The migration reads the linked legacy Trakt client configuration (or the same-scope configuration for an older unlinked import), verifies the existing bearer with Trakt, and seals the credentials on the same connection ID. Existing grants still target that ID. The migration removes the old config in the same transaction and refuses to proceed if it finds other connections that may depend on it. A repeated run on the migrated connection exits successfully without changing the row. Migration requires a still-valid bearer and the original callback URI. If either is unavailable, import an independently authorized pair and explicitly regrant access.

See `docs/migration-rehearsals/trakt-vault-move.md` for the separate v3.1 vault-move authorization rehearsal.
