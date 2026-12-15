import { describe, expect } from "vitest";

import {
  decideApproval,
  pendingApprovalsNow,
  waitForApproval,
} from "../src/control.js";
import { throughMitm } from "../src/mitm.js";
import { throughProxy } from "../src/proxy.js";
import { scenario } from "../src/scenario.js";

/** Send the path in absolute form so the gateway sees the raw dot segments. */
const DOTTED =
  "/repos/a/b/issues/1/%2e%2e/%2e%2e/%2e%2e/%2e%2e/repos/c/d/issues/2";

const approvalWorld = (host: string) => ({
  withApiKey: true,
  rules: [
    {
      name: "writes need approval",
      action: "allow" as const,
      requireApproval: true,
      targets: [{ hostPattern: host }],
    },
  ],
});

/**
 * A held change to an existing record leads its card with a link to that
 * record, built by the gateway from the request's own API host and path.
 * Deny the held GitHub edit so nothing reaches the real service.
 */
describe("record links on approval cards (wire-level)", () => {
  scenario(
    "a held GitHub issue edit leads with a link to the issue",
    async (cx) => {
      await cx.seed(approvalWorld("api.github.com"));
      const gw = await cx.startGateway();

      const held = throughMitm(gw.origin, {
        authority: "api.github.com:443",
        path: "/repos/acme/web/issues/42",
        method: "PATCH",
        token: cx.ids.sessionToken,
        caPath: gw.caPath,
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ state: "closed" }),
      });
      const row = await waitForApproval(gw, cx.ids.apiKey);
      expect(row.summary?.details[0]).toEqual({
        label: "Issue",
        value: "acme/web#42",
        url: "https://github.com/acme/web/issues/42",
      });

      expect(
        row.summary?.details.filter((detail) => detail.label === "Issue"),
      ).toHaveLength(1);
      expect(
        row.summary?.details.filter(
          (detail) => detail.value === "42" || detail.value === "acme/web#42",
        ),
      ).toHaveLength(1);
      expect(row.summary?.details).toContainEqual({
        label: "Endpoint",
        value: "/repos/acme/web/issues/42",
      });

      await decideApproval(gw, cx.ids.apiKey, row.id, "deny");
      expect((await held).status).toBe(403);
    },
  );

  scenario(
    "rejects literal and encoded dot segments before reaching the upstream",
    async (cx) => {
      const upstream = await cx.upstreamTls();
      upstream.respond({ status: 200, body: "{}" });
      await cx.seed({
        rules: [
          {
            name: "allow the local upstream",
            action: "allow",
            targets: [{ hostPattern: "127.0.0.1" }],
          },
        ],
      });
      const gw = await cx.startGateway();

      for (const path of [DOTTED, DOTTED.replaceAll("%2e", ".")]) {
        const response = await throughProxy(gw.origin, {
          method: "PATCH",
          url: `https://${upstream.authority}${path}`,
          token: cx.ids.sessionToken,
          body: "{}",
        });
        expect(response.status, path).toBe(400);
        expect(response.json(), path).toEqual({
          error: "Ambiguous request path",
        });
      }
      expect(upstream.requests()).toHaveLength(0);

      const allowed = await throughProxy(gw.origin, {
        method: "PATCH",
        url: `https://${upstream.authority}/repos/c/d/issues/2`,
        token: cx.ids.sessionToken,
        body: "{}",
      });
      expect(allowed.status).toBe(200);
      expect(upstream.requests()).toHaveLength(1);
    },
  );

  scenario(
    "rejects a dotted GitHub path before creating an approval card or record link",
    async (cx) => {
      await cx.seed(approvalWorld("api.github.com"));
      const gw = await cx.startGateway();

      const response = await throughProxy(gw.origin, {
        method: "PATCH",
        url: `https://api.github.com${DOTTED}`,
        token: cx.ids.sessionToken,
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ state: "closed" }),
      });
      expect(response.status).toBe(400);
      expect(response.json()).toEqual({ error: "Ambiguous request path" });
      expect(await pendingApprovalsNow(gw, cx.ids.apiKey)).toEqual([]);
    },
  );
});
