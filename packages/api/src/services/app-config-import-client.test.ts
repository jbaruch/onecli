import { beforeEach, describe, expect, it, vi } from "vitest";

await vi.hoisted(async () => {
  const { installTestCapabilities } =
    await import("../testing/build-capabilities");
  installTestCapabilities(true);
});

interface Conn {
  id: string;
  workspaceId: string;
  appConfigId: string | null;
  deletedAt: Date | null;
}

const store = vi.hoisted(() => ({
  row: null as {
    id: string;
    settings: Record<string, string>;
    credentials: string | null;
    enabled: boolean;
  } | null,
  connections: [] as Conn[],
}));

vi.mock("@onecli/db", () => ({
  Prisma: {},
  db: {
    appConfig: { findUnique: async () => store.row },
    workspace: {
      findUnique: async () => ({ organizationId: "org-1" }),
      findFirst: async () => ({ organizationId: "org-1" }),
    },
    appConnection: {
      findMany: async ({
        where,
      }: {
        where: {
          workspaceId: string;
          appConfigId: string;
          deletedAt: null;
          id: { notIn: string[] };
        };
      }) =>
        store.connections
          .filter(
            (c) =>
              c.workspaceId === where.workspaceId &&
              c.appConfigId === where.appConfigId &&
              c.deletedAt === null &&
              !where.id.notIn.includes(c.id),
          )
          .map((c) => ({ id: c.id })),
    },
  },
}));

vi.mock("../providers", () => ({
  getCrypto: () => ({
    encrypt: async (s: string) => `enc:${s}`,
    decrypt: async (s: string) => s.slice(4),
  }),
}));

vi.mock("../lib/logger", () => {
  const logger = {
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
    child: () => logger,
  };
  return { logger };
});

import { assertImportedClientCompatible } from "./app-config-service";

const scope = { workspaceId: "ws-1" };

beforeEach(() => {
  store.row = {
    id: "cfg-1",
    settings: { clientId: "client-a" },
    credentials: `enc:${JSON.stringify({ clientSecret: "secret-a" })}`,
    enabled: true,
  };
  store.connections = [
    { id: "c1", workspaceId: "ws-1", appConfigId: "cfg-1", deletedAt: null },
  ];
});

describe("assertImportedClientCompatible (Trakt second-account import)", () => {
  it("refuses a different client while another connection depends on the saved one", async () => {
    await expect(
      assertImportedClientCompatible(scope, "trakt", "client-b", "secret-b"),
    ).rejects.toMatchObject({
      code: "CONFLICT",
      message: expect.stringContaining("different OAuth client"),
    });
  });

  it("refuses the same client id with a different secret", async () => {
    await expect(
      assertImportedClientCompatible(scope, "trakt", "client-a", "secret-b"),
    ).rejects.toMatchObject({ code: "CONFLICT" });
  });

  it("accepts the identical client", async () => {
    await expect(
      assertImportedClientCompatible(scope, "trakt", "client-a", "secret-a"),
    ).resolves.toBeUndefined();
  });

  it("lets the only dependent connection replace its own client", async () => {
    await expect(
      assertImportedClientCompatible(scope, "trakt", "client-b", "secret-b", [
        "c1",
      ]),
    ).resolves.toBeUndefined();
  });

  it("still refuses when a second dependent exists beside the replaced one", async () => {
    store.connections.push({
      id: "c2",
      workspaceId: "ws-1",
      appConfigId: "cfg-1",
      deletedAt: null,
    });
    await expect(
      assertImportedClientCompatible(scope, "trakt", "client-b", "secret-b", [
        "c1",
      ]),
    ).rejects.toMatchObject({ code: "CONFLICT" });
  });

  it("ignores deleted dependents and an empty workspace", async () => {
    store.connections[0]!.deletedAt = new Date();
    await expect(
      assertImportedClientCompatible(scope, "trakt", "client-b", "secret-b"),
    ).resolves.toBeUndefined();
    store.row = null;
    await expect(
      assertImportedClientCompatible(scope, "trakt", "client-b", "secret-b"),
    ).resolves.toBeUndefined();
  });
});
