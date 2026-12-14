import { db } from "@onecli/db";
import { trakt } from "../src/apps/trakt";
import { scopedOwner } from "../src/lib/ciphertext-owners";
import { cryptoService } from "../src/lib/crypto";
import { appConfigKey, scopeWhere } from "../src/services/tenant-scope";

class MigrationError extends Error {}

async function migrate(id: string) {
  const row = await db.appConnection.findFirst({
    where: { id, provider: "trakt", deletedAt: null, status: "connected" },
  });
  if (!row?.credentials)
    throw new MigrationError("Live Trakt connection not found.");

  const owner = await scopedOwner("appConnection", row, row.id);
  const previous = JSON.parse(
    await cryptoService.decrypt(row.credentials, owner),
  );
  if (!row.appConfigId && previous.client_secret && previous.trakt_user_uuid) {
    return "Trakt connection already migrated.";
  }

  const scope =
    row.scope === "workspace"
      ? { workspaceId: row.workspaceId ?? undefined }
      : { organizationId: row.organizationId ?? undefined };
  // Older imports could have a same-scope config without a provenance link.
  const config = await db.appConfig.findUnique({
    where: row.appConfigId
      ? { id: row.appConfigId }
      : appConfigKey(scope, "trakt"),
  });
  if (
    !config?.credentials ||
    config.provider !== "trakt" ||
    config.scope !== row.scope ||
    (row.scope === "workspace"
      ? config.workspaceId !== row.workspaceId
      : config.organizationId !== row.organizationId) ||
    (config.settings as { clientId?: unknown } | null)?.clientId !==
      previous.client_id
  ) {
    throw new MigrationError(
      "Trakt connection and its legacy OAuth config do not match.",
    );
  }

  const { clientSecret } = JSON.parse(
    await cryptoService.decrypt(
      config.credentials,
      await scopedOwner("appConfig", config, config.id),
    ),
  );
  const method = trakt.connectionMethod;
  if (method.type !== "credentials_import")
    throw new MigrationError("Trakt import unavailable.");
  const { credentials } = await method.exchangeCredentials({
    clientId: previous.client_id,
    clientSecret,
    redirectUri: previous.redirect_uri,
    accessToken: previous.access_token,
    refreshToken: previous.refresh_token,
  });
  if (
    previous.trakt_user_uuid !== undefined &&
    previous.trakt_user_uuid !== credentials.trakt_user_uuid
  ) {
    throw new MigrationError("Trakt bearer does not match the stored account.");
  }

  const encrypted = await cryptoService.encrypt(
    JSON.stringify(credentials),
    owner,
  );
  await db.$transaction(async (tx) => {
    const other = await tx.appConnection.findFirst({
      where: {
        id: { not: id },
        OR: [
          { appConfigId: config.id },
          { ...scopeWhere(scope), provider: "trakt", appConfigId: null },
        ],
      },
      select: { id: true },
    });
    if (other) {
      throw new MigrationError(
        "This migration expects a single legacy Trakt connection in the scope.",
      );
    }
    const result = await tx.appConnection.updateMany({
      where: {
        id,
        deletedAt: null,
        status: "connected",
        credentials: row.credentials,
        appConfigId: row.appConfigId,
        updatedAt: row.updatedAt,
      },
      data: { credentials: encrypted, appConfigId: null },
    });
    if (result.count !== 1)
      throw new MigrationError("Trakt connection changed. Retry offline.");
    const removed = await tx.appConfig.deleteMany({
      where: {
        id: config.id,
        updatedAt: config.updatedAt,
        credentials: config.credentials,
      },
    });
    if (removed.count !== 1)
      throw new MigrationError("Trakt OAuth config changed. Retry offline.");
  });
  return "Trakt connection migrated. Existing grants still target the same connection.";
}

const [id, ...extra] = process.argv.slice(2);
if (!id || extra.length) {
  console.error("Usage: tsx scripts/migrate-trakt-connection.ts CONNECTION_ID");
  process.exitCode = 1;
} else {
  migrate(id)
    .then(console.log)
    .catch((error: unknown) => {
      // JSON, database and crypto errors may embed submitted values.
      console.error(
        error instanceof MigrationError
          ? error.message
          : "Trakt migration failed. Verify the legacy config, bearer and database settings before retrying.",
      );
      process.exitCode = 1;
    })
    .finally(() => db.$disconnect());
}
