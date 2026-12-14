# Native Trakt token renewal

The Trakt connection imports an existing authorized access/refresh token pair and its OAuth client, including the exact redirect URI registered for that application. Import validates the bearer with a read-only account request. It does not spend the refresh token. The API stores the client in its encrypted app configuration and links the connection to it.

The imported bearer has no trustworthy mint timestamp, so its stored expiry is zero. The first gateway request renews it through the normal cross-instance refresh lock and encrypted token-pair persistence. Import pins the Trakt user UUID. The gateway checks each renewed bearer against that UUID before storing or using it. Reimport connections without a UUID. If verification fails after rotation, the old refresh token may already be spent and reconnection may be required. Further renewals use the provider's returned lifetime. The connection stores `redirect_uri`; Trakt JSON refresh requests include it unchanged, as required by the [current token contract](https://developer.trakt.tv/?operation=postOauthToken&section=reference). Do not guess it or substitute a new callback when importing an existing grant. Agents receive the API response, not the credentials. Injection is confined to `api.trakt.tv` and supplies the bearer, client ID and API version.

## Cutover from an existing refresher

1. Verify the imported account identity before changing grants. Keep the existing encrypted OneCLI database backup and the current bridge configuration available privately.
2. Pause the old refresher before the first request using the native connection. Trakt rotates refresh tokens; two refresh owners must not run together.
3. Grant the native connection to the intended agent and verify a read-only request after the forced initial refresh. Check that the new encrypted credentials persisted, then verify another request reuses that pair.
4. Retire the generic bearer injection and the old renewal cron only after those checks. Preserve unrelated grants and cron entries.

After native renewal, the old bridge's refresh token is stale. Restoring an old token file is not a rollback; any recovery must use the latest stored pair. Never print token responses or put credentials in process arguments, source files or agent environments.

## Maintaining the HTTP identity

Trakt's edge rejects a bare HTTP-client user agent on its OAuth endpoint. The API import and gateway refresh use matching `TRAKT_USER_AGENT` constants in `packages/api/src/apps/trakt.ts` and `apps/gateway/crates/apps/src/lib.rs`. The Trakt integration maintainer checks [Chromium Stable](https://chromiumdash.appspot.com/fetch_releases?channel=Stable&platform=Mac&num=1) monthly, updates both values together and verifies an actual refresh. Only Trakt receives the user-agent override. Trakt OAuth refresh requests refuse redirects to keep client credentials and rotating refresh tokens on the configured endpoint.

## One OAuth client per workspace

Each vault or organization stores one Trakt OAuth client, and each connection's refresh token is bound to the client that minted it. Importing a second account with a different client ID or secret is refused (409, `oauth_client_conflict`) while another live connection depends on the saved client, so it can never overwrite it and break that connection's renewal. Reconnecting the only dependent connection may change the client. To use two Trakt applications, use separate vaults, or import the second account with the same application's client.

## Gmail cancellation marker

The fork's opaque Gmail cancellation trace marker was dropped with the Gmail tracing patches. Diagnostic equivalents are the Calendar approval card (now `Cancel calendar event` with its `Status`), the policy decision recorded for destructive writes, and upstream's response-status and typed send/timeout errors. No marker was restored.

## Migration

See `docs/migration-rehearsals/trakt-vault-move.md` for the v3.1 vault-move authorization rehearsal and the pre-move gate.
