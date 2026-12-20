import type { AppPermissionDefinition } from "./types";

// Reading a subscription: pull its messages, then acknowledge them so they
// aren't delivered again. Anything else the account's IAM allows needs approval.
export const googleCloudPubsubPermissions: AppPermissionDefinition = {
  provider: "google-cloud-pubsub",
  groups: [
    {
      category: "read",
      tools: [
        {
          id: "pull_messages",
          name: "Pull messages",
          description: "Pull messages from a subscription",
          hostPattern: "pubsub.googleapis.com",
          pathPattern: "/v1/projects/*/subscriptions/*:pull",
          method: "POST",
        },
      ],
    },
    {
      category: "write",
      tools: [
        {
          id: "acknowledge_messages",
          name: "Acknowledge messages",
          description:
            "Acknowledge pulled messages so the subscription drops them",
          hostPattern: "pubsub.googleapis.com",
          pathPattern: "/v1/projects/*/subscriptions/*:acknowledge",
          method: "POST",
        },
      ],
    },
  ],
};
