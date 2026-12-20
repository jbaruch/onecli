# Google Cloud Pub/Sub

A credentials-import app for a Google Cloud service account that reads Pub/Sub. The Mini's spend sampler (`jbaruch/mini-watcher`, `host-jobs/spend`) uses it to read Google Cloud's month-to-date cost from a billing budget's notifications, which Google publishes to a topic several times a day. No Google API serves that number directly.

Import the account's JSON key on the connection's page. The API exchanges it for a token as Vertex AI does (`packages/api/src/apps/google-service-account.ts`). The gateway re-mints tokens from the stored key.

Three limits apply, each narrower than the last:

- The gateway injects the token on `pubsub.googleapis.com` under `/v1/projects/` only.
- The catalog lists pulling and acknowledging a subscription. Other requests need approval.
- The account's IAM grant is Pub/Sub Subscriber on one subscription. It holds no project role.

This patch targets `deploy/nanoclaw-trakt-v2.14.0`, the running build. The rebase onto v3.4.0 (`base/mini-v3.4.0`, nanoclaw#1954) must carry it.
