import { exchangeServiceAccount } from "./google-service-account";
import type { AppDefinition } from "./types";

/**
 * A Google Cloud service account, for Pub/Sub only: the gateway injects its
 * token on pubsub.googleapis.com and nowhere else. Grant the account roles on
 * the subscriptions or topics it needs, not on the project.
 */
export const googleCloudPubsub: AppDefinition = {
  id: "google-cloud-pubsub",
  name: "Google Cloud Pub/Sub",
  apiDocsUrl: "https://cloud.google.com/pubsub/docs/reference/rest",
  icon: "/icons/google-cloud-pubsub.svg",
  description:
    "Pull and acknowledge Pub/Sub messages as a Google Cloud service account.",
  connectionMethod: {
    type: "credentials_import",
    fields: [
      {
        name: "clientEmail",
        label: "Service Account Email",
        placeholder: "sa@project.iam.gserviceaccount.com",
      },
      {
        name: "projectId",
        label: "GCP Project ID",
        description: "The service account's project",
        placeholder: "my-gcp-project",
      },
      {
        name: "privateKey",
        label: "Private Key",
        description: "RSA private key from the service account's JSON key",
        placeholder: "-----BEGIN PRIVATE KEY-----...",
        secret: true,
      },
    ],
    exchangeCredentials: exchangeServiceAccount,
    fileImport: {
      label: "Import service account JSON",
      accept: ".json,application/json",
      keyMap: {
        private_key: "privateKey",
        client_email: "clientEmail",
        project_id: "projectId",
      },
    },
  },
  labelHint: 'e.g. "billing-budget"',
};
