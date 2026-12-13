import { db, Prisma } from "@onecli/db";
import { configKeyFor } from "../apps/oauth/groups";
import {
  extractLabel,
  findDuplicateConnection,
} from "../lib/connection-display";
import {
  assertImportedClientCompatible,
  saveAppConfigWithoutDisconnect,
} from "./app-config-service";
import {
  createConnection,
  listConnectionsByProvider,
  reconnectConnection,
} from "./connection-service";
import { ServiceError } from "./errors";
import { appDefaultFor, VAULT_POLICY_TX_OPTIONS } from "./permission-service";
import { scopeCreate, type TenantScope } from "./tenant-scope";

export const connectImportedOAuth = async (
  scope: TenantScope,
  provider: string,
  credentials: Record<string, unknown>,
  client: { id: string; secret: string },
  options?: {
    scopes?: string[];
    metadata?: Record<string, unknown>;
    label?: string;
    userId?: string;
  },
  connectionId?: string,
  beforeCreate?: () => Promise<void>,
) => {
  const owner = scopeCreate(scope);
  const lock = JSON.stringify([
    "oauth-import",
    owner.scope,
    owner.workspaceId ?? owner.organizationId,
    configKeyFor(provider),
  ]);
  const appDefault = scope.workspaceId
    ? await appDefaultFor(scope.workspaceId, provider)
    : null;
  return db.$transaction(
    async (tx) => {
      // Lock the config key even when its row does not yet exist. Read committed
      // lets a waiter see the prior import's config and connection after commit.
      await tx.$executeRaw`SELECT pg_advisory_xact_lock(hashtextextended(${lock}, 0))`;
      const existing = await listConnectionsByProvider(scope, provider, tx);
      const replacement = connectionId
        ? existing.find((row) => row.id === connectionId)
        : findDuplicateConnection(
            existing,
            options?.label || extractLabel(options?.metadata) || null,
            options?.metadata,
          );
      if (connectionId && !replacement) {
        throw new ServiceError("NOT_FOUND", "Connection not found");
      }
      await assertImportedClientCompatible(
        scope,
        provider,
        client.id,
        client.secret,
        replacement ? [replacement.id] : [],
        tx,
      );
      if (!replacement) await beforeCreate?.();
      const config = await saveAppConfigWithoutDisconnect(
        scope,
        provider,
        client.id,
        client.secret,
        tx,
      );
      const connectOptions = { ...options, appConfigId: config.id };
      if (replacement) {
        return {
          connection: await reconnectConnection(
            scope,
            replacement.id,
            credentials,
            connectOptions,
            tx,
          ),
          created: null,
        };
      }
      const fresh = await createConnection(
        scope,
        provider,
        credentials,
        { ...connectOptions, appDefault },
        tx,
      );
      return {
        connection: fresh,
        created: { id: fresh.id, label: fresh.label },
      };
    },
    {
      ...VAULT_POLICY_TX_OPTIONS,
      isolationLevel: Prisma.TransactionIsolationLevel.ReadCommitted,
    },
  );
};
