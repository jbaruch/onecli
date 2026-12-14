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
let create: typeof import("./connection-service").createConnection;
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
    ({ createConnection: create } = await import("./connection-service"));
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
  const credentials = {
    access_token: "token",
    refresh_token: "refresh",
    trakt_user_uuid: "account-a",
  };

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

  it("keeps an existing connection bound to its original Trakt account", async () => {
    const scope = { workspaceId: vault };
    const original = await connect(scope, "trakt", credentials, first, {
      label: "Custom label",
    });
    const where = { id: original.connection.id };
    const saved = await db.appConnection.findUniqueOrThrow({ where });
    const otherAccount = { ...credentials, trakt_user_uuid: "account-b" };

    for (const id of [undefined, original.connection.id]) {
      await expect(
        connect(
          scope,
          "trakt",
          otherAccount,
          first,
          { label: "custom label" },
          id,
        ),
      ).rejects.toMatchObject({
        code: "CONFLICT",
        message: expect.stringContaining("same verified Trakt account"),
      });
      expect(await db.appConnection.findUniqueOrThrow({ where })).toEqual(
        saved,
      );
    }

    const renewed = await connect(
      scope,
      "trakt",
      { ...credentials, access_token: "new token" },
      first,
      { label: "Custom label", metadata: { username: "renamed-account" } },
    );
    expect(renewed).toMatchObject({
      created: null,
      connection: { id: original.connection.id },
    });
    expect(
      (await db.appConnection.findUniqueOrThrow({ where })).credentials,
    ).not.toBe(saved.credentials);

    const separate = await connect(scope, "trakt", otherAccount, first, {
      label: "Separate account",
    });
    expect(separate.created?.id).toBe(separate.connection.id);
    expect(separate.connection.id).not.toBe(original.connection.id);
  });

  it("rejects replacing an older Trakt connection with no verified UUID", async () => {
    const scope = { workspaceId: vault };
    const legacy = await create(
      scope,
      "trakt",
      { access_token: "legacy" },
      { label: "Legacy account" },
    );
    const where = { id: legacy.id };
    const saved = await db.appConnection.findUniqueOrThrow({ where });
    await expect(
      connect(scope, "trakt", credentials, first, { label: "Legacy account" }),
    ).rejects.toMatchObject({
      code: "CONFLICT",
      message: expect.stringContaining("same verified Trakt account"),
    });
    expect(await db.appConnection.findUniqueOrThrow({ where })).toEqual(saved);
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

    await expect(
      connect(
        scope,
        "trakt",
        { ...credentials, trakt_user_uuid: "account-b" },
        second,
        undefined,
        original.connection.id,
      ),
    ).rejects.toMatchObject({
      code: "CONFLICT",
      message: expect.stringContaining("same verified Trakt account"),
    });
    expect(await config(scope, "trakt")).toMatchObject({
      fields: { clientId: first.id, clientSecret: first.secret },
    });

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
