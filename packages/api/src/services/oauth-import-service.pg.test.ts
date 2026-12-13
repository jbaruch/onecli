import { randomBytes } from "node:crypto";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  deferred,
  proofDatabaseUrl,
  waitForLockWaiters,
} from "../testing/pg-proof";

const url = proofDatabaseUrl();
const suffix = randomBytes(6).toString("hex");
const org = `oauth-import-proof-org-${suffix}`;
const vault = `oauth-import-proof-vault-${suffix}`;
let db: typeof import("@onecli/db").db;
let connect: typeof import("./oauth-import-service").connectImportedOAuth;
let config: typeof import("./app-config-service").getAppConfigCredentials;

describe.skipIf(!url)("atomic Trakt OAuth imports", () => {
  beforeAll(async () => {
    process.env.DATABASE_URL = url!;
    process.env.SECRET_ENCRYPTION_KEY ||= randomBytes(32).toString("base64");
    (await import("../testing/build-capabilities")).installTestCapabilities(
      false,
    );
    (await import("../edition-defaults")).ensureEditionDefaults();
    ({ db } = await import("@onecli/db"));
    ({ connectImportedOAuth: connect } =
      await import("./oauth-import-service"));
    ({ getAppConfigCredentials: config } =
      await import("./app-config-service"));
    await db.organization.create({ data: { id: org, name: org, slug: org } });
    await db.workspace.create({
      data: { id: vault, name: vault, organizationId: org },
    });
  });

  afterAll(async () => {
    if (!db) return;
    await db.appConnection.deleteMany({
      where: { OR: [{ organizationId: org }, { workspaceId: vault }] },
    });
    await db.appConfig.deleteMany({
      where: { OR: [{ organizationId: org }, { workspaceId: vault }] },
    });
    await db.workspace.deleteMany({ where: { id: vault } });
    await db.organization.deleteMany({ where: { id: org } });
    await db.$disconnect();
  });

  const first = { id: "client-a", secret: "secret-a" };
  const second = { id: "client-b", secret: "secret-b" };
  const credentials = { access_token: "token", refresh_token: "refresh" };

  it("serializes the first two vault imports even before a config row exists", async () => {
    const scope = { workspaceId: vault };
    const entered = deferred();
    const release = deferred();
    const winner = connect(
      scope,
      "trakt",
      credentials,
      first,
      { label: "first" },
      undefined,
      async () => {
        entered.release();
        await release.promise;
      },
    );
    // Attach handlers before each race participant can reject.
    const started = await Promise.race([entered.promise, winner]);
    expect(started).toBeUndefined();
    const loser = connect(scope, "trakt", credentials, second, {
      label: "second",
    });
    const conflict = expect(loser).rejects.toMatchObject({ code: "CONFLICT" });
    try {
      await waitForLockWaiters(db, { queryLike: "%pg_advisory_xact_lock%" });
    } finally {
      release.release();
      await Promise.all([winner, conflict]);
    }
    const saved = await config(scope, "trakt");
    expect(saved?.fields).toMatchObject({
      clientId: first.id,
      clientSecret: first.secret,
    });
    expect(
      await db.appConnection.findMany({
        where: scope,
        select: { label: true, appConfigId: true },
      }),
    ).toEqual([{ label: "first", appConfigId: saved?.appConfigId }]);
  });

  it("rejects an org client collision and permits a sole dependent to reconnect", async () => {
    const scope = { organizationId: org };
    const original = await connect(scope, "trakt", credentials, first, {
      label: "first",
    });
    await expect(
      connect(scope, "trakt", credentials, second, { label: "second" }),
    ).rejects.toMatchObject({ code: "CONFLICT" });
    expect(await config(scope, "trakt")).toMatchObject({
      fields: { clientId: first.id },
    });
    expect(await db.appConnection.count({ where: scope })).toBe(1);

    const updated = await connect(
      scope,
      "trakt",
      credentials,
      second,
      undefined,
      original.connection.id,
    );
    expect(updated).toMatchObject({
      created: null,
      connection: { id: original.connection.id },
    });
    const saved = await config(scope, "trakt");
    expect(saved?.fields).toMatchObject({
      clientId: second.id,
      clientSecret: second.secret,
    });
    expect(
      await db.appConnection.findUnique({
        where: { id: original.connection.id },
      }),
    ).toMatchObject({ appConfigId: saved?.appConfigId });
  });
});
