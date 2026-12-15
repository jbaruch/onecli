import { describe, expect, it } from "vitest";
import { hostMatches, pathMatches } from "../../lib/path-match";
import { xPermissions } from "./x";

describe("X conversation read permission", () => {
  const allowed = (method: string, host: string, path: string) =>
    xPermissions.groups
      .flatMap(({ tools }) => tools)
      .some(
        (tool) =>
          tool.id === "list_dm_conversation_events" &&
          tool.method === method &&
          hostMatches(host, tool.hostPattern) &&
          pathMatches(path, tool.pathPattern),
      );

  it("matches a conversation GET and no nearby writes or foreign host", () => {
    const path = "/2/dm_conversations/123-456/dm_events";
    expect(allowed("GET", "api.x.com", path)).toBe(true);
    expect(allowed("POST", "api.x.com", path)).toBe(false);
    expect(allowed("GET", "other.example", path)).toBe(false);
    expect(
      allowed("GET", "api.x.com", "/2/dm_conversations/123-456/messages"),
    ).toBe(false);
  });
});
