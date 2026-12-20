# Google Cloud Pub/Sub

The Mini's spend sampler (`jbaruch/mini-watcher`, `host-jobs/spend`) reads Google Cloud's month-to-date cost from a billing budget's Pub/Sub notifications. Google publishes them several times a day.

1. Grant the service account Pub/Sub Subscriber on the budget subscription only.
2. Add the `google-cloud-pubsub` service to the mini-watcher spend vault and import the service account JSON there. Set the service level to ask right after import.
3. Allow the two catalog tools, `pull_messages` and `acknowledge_messages`. Run the sampler's session in that vault.

The API uses the same service-account exchange as Vertex AI. The gateway refreshes the access token from the stored key and injects it only for the Pub/Sub REST API on `pubsub.googleapis.com` under `/v1/projects/`.
