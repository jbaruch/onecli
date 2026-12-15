import { expect, it } from "vitest";
import { allGroupTools } from "../../apps/app-permissions";
import { gmailPermissions } from "../../apps/app-permissions/gmail";
import { appTargetMatches } from "./translate/app-catalog";

const toolIds = gmailPermissions.groups.flatMap((group) =>
  allGroupTools(group).map((tool) => tool.id),
);

it.each([
  ["send_email", "POST", "messages/send"],
  ["create_draft", "POST", "drafts"],
  ["update_draft", "PUT", "drafts/draft-id"],
  ["send_draft", "POST", "drafts/send"],
  ["import_message", "POST", "messages/import"],
  ["insert_message", "POST", "messages"],
])(
  "matches exactly the same tools for uploads to %s",
  (tool, method, suffix) => {
    const path = `/gmail/v1/users/me/${suffix}`;
    for (const form of [path, `/upload${path}?uploadType=multipart`]) {
      const request = {
        host: "gmail.googleapis.com",
        method,
        path: form,
        agentId: "fixture-agent",
        hasInjections: true,
        isLlmHost: false,
      };
      expect(
        toolIds
          .filter((id) => appTargetMatches(request, "gmail", [id], null))
          .sort(),
        form,
      ).toEqual([tool, "write_all"]);
    }
  },
);
