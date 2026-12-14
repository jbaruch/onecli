import {
  allGroupTools,
  getAppPermissionDefinition,
  hostPatternsOf,
  type AppTool,
} from "../../../apps/app-permissions";
import { endpointMatches } from "../endpoint-match";
import { hostMatches, pathMatches } from "../../../lib/path-match";
import { classifyGraphqlBody } from "../graphql";
import { classifyGoogleWrite } from "../google-write";
import type { OldCondition, PolicyRequest } from "../types";

/** Look up a catalog tool by (provider, toolId) — mirrors resolvePermissionChanges. */
export const getAppTool = (
  provider: string,
  toolId: string,
): AppTool | undefined => {
  const def = getAppPermissionDefinition(provider);
  if (!def) return undefined;
  for (const group of def.groups) {
    for (const tool of allGroupTools(group)) {
      if (tool.id === toolId) return tool;
    }
  }
  return undefined;
};

export interface RuleVariant {
  pathPattern: string;
  method: string | null;
}

/**
 * The paths×methods a tool fans into: its path plus aliases, times its methods
 * (`null` = any method). The gateway re-expands an app target the same way
 * (`catalog.rs::app_target_matches`).
 */
export const allRuleVariants = (tool: AppTool): RuleVariant[] => {
  const paths = [tool.pathPattern, ...(tool.aliasPatterns ?? [])];
  const methods: (string | null)[] = tool.methods ?? [tool.method ?? null];
  return paths.flatMap((p) =>
    methods.map((m) => ({ pathPattern: p, method: m })),
  );
};

// Mirrors the path-scoped Gmail host rules in the gateway injection registry.
const gmailMirrorMatches = (host: string, path: string): boolean =>
  host === "www.googleapis.com" &&
  (pathMatches(path, "/gmail/*") || pathMatches(path, "/batch/gmail/*"));

/**
 * Does `request` hit any tool in an app target? A tool matches when the request
 * host matches the tool's host and any of its path×method variants matches
 * (subject to the rule's conditions), and - for a `graphqlOps`-tagged tool -
 * when the fail-closed body classifier agrees with the tool's operation kind.
 * An unknown toolId matches nothing.
 */
export const appTargetMatches = (
  request: PolicyRequest,
  provider: string,
  toolIds: string[],
  conditions: OldCondition[] | null,
): boolean =>
  toolIds.some((toolId) => {
    const tool = getAppTool(provider, toolId);
    if (!tool) return false;
    const gmailMirror =
      provider === "gmail" &&
      !tool.catalogHostsOnly &&
      gmailMirrorMatches(request.host, request.path);
    if (
      !gmailMirror &&
      !hostPatternsOf(tool).some((h) => hostMatches(request.host, h))
    )
      return false;
    if (
      tool.googleWriteOps &&
      classifyGoogleWrite(
        provider,
        request.method,
        request.path,
        request.body,
      ) !== tool.googleWriteOps
    )
      return false;
    if (tool.graphqlOps) {
      // A URL query string fails closed to "mutation": some GraphQL servers
      // honor `?query=` URL operations and the path matcher strips query
      // strings, so a URL param could smuggle an operation the body
      // classifier never saw. Mirrors catalog.rs.
      const classified = request.path.includes("?")
        ? "mutation"
        : classifyGraphqlBody(request.body);
      if (classified !== tool.graphqlOps) return false;
    }
    return allRuleVariants(tool).some((v) =>
      endpointMatches(request, {
        pathPattern: v.pathPattern,
        method: v.method,
        conditions,
      }),
    );
  });

/**
 * Whole-app matching for an app or connection target with no named tools.
 * Matches catalog hosts and the path-scoped Gmail mirror. Method and rule
 * conditions are ignored here, as in the empty-tools branch of the gateway's
 * `catalog.rs::app_target_matches`.
 */
export const providerHostMatches = (
  host: string,
  provider: string,
  path?: string,
): boolean => {
  const def = getAppPermissionDefinition(provider);
  if (!def) return false;
  return (
    (provider === "gmail" &&
      path !== undefined &&
      gmailMirrorMatches(host, path)) ||
    def.groups.some((group) =>
      allGroupTools(group).some((tool) =>
        hostPatternsOf(tool).some((pattern) => hostMatches(host, pattern)),
      ),
    )
  );
};
