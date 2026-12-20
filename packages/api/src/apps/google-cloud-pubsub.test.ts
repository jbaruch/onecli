import { generateKeyPairSync, createVerify } from "crypto";
import { afterEach, describe, expect, it, vi } from "vitest";
import { googleCloudPubsub } from "./google-cloud-pubsub";
import { getAppPermissionDefinitions } from "./app-permissions/index";

const method = googleCloudPubsub.connectionMethod;
if (method.type !== "credentials_import")
  throw new Error("expected credential import");

const { privateKey, publicKey } = generateKeyPairSync("rsa", {
  modulusLength: 2048,
  privateKeyEncoding: { type: "pkcs8", format: "pem" },
  publicKeyEncoding: { type: "spki", format: "pem" },
});
const fields = {
  clientEmail: "reader@fixture-project.iam.gserviceaccount.com",
  projectId: "fixture-project",
  privateKey,
};

afterEach(() => vi.unstubAllGlobals());

describe("Google Cloud Pub/Sub service-account import", () => {
  it("signs a cloud-platform JWT with the key and keeps the key for the gateway's refresh", async () => {
    const fetch = vi
      .fn()
      .mockResolvedValue(
        Response.json({ access_token: "ya29.fixture", expires_in: 3599 }),
      );
    vi.stubGlobal("fetch", fetch);
    const result = await method.exchangeCredentials(fields);
    expect(fetch).toHaveBeenCalledOnce();
    const [url, init] = fetch.mock.calls[0] as [string, RequestInit];
    expect(url).toBe("https://oauth2.googleapis.com/token");
    const body = init.body as URLSearchParams;
    expect(body.get("grant_type")).toBe(
      "urn:ietf:params:oauth:grant-type:jwt-bearer",
    );
    const [header, claims, signature] = body.get("assertion")!.split(".");
    const verify = createVerify("RSA-SHA256");
    verify.update(`${header}.${claims}`);
    expect(verify.verify(publicKey, signature!, "base64url")).toBe(true);
    expect(
      JSON.parse(Buffer.from(claims!, "base64url").toString()),
    ).toMatchObject({
      iss: fields.clientEmail,
      scope: "https://www.googleapis.com/auth/cloud-platform",
    });
    expect(result.credentials).toMatchObject({
      type: "service_account",
      access_token: "ya29.fixture",
      private_key: privateKey,
      client_email: fields.clientEmail,
      project_id: "fixture-project",
    });
    expect(result.metadata).toMatchObject({ username: fields.clientEmail });
  });

  it("refuses a key without its account or project", async () => {
    await expect(
      method.exchangeCredentials({ ...fields, clientEmail: "" }),
    ).rejects.toThrow("Service account email and private key are required");
    await expect(
      method.exchangeCredentials({ ...fields, projectId: "" }),
    ).rejects.toThrow("GCP Project ID is required");
  });

  it("imports a service account JSON key file", () => {
    expect(method.fileImport?.keyMap).toEqual({
      private_key: "privateKey",
      client_email: "clientEmail",
      project_id: "projectId",
    });
  });

  it("catalogs only pulling and acknowledging", () => {
    const def = getAppPermissionDefinitions().find(
      (d) => d.provider === "google-cloud-pubsub",
    );
    expect(
      def?.groups.flatMap((g) =>
        g.tools.map((t) => `${t.method} ${t.pathPattern}`),
      ),
    ).toEqual([
      "POST /v1/projects/*/subscriptions/*:pull",
      "POST /v1/projects/*/subscriptions/*:acknowledge",
    ]);
  });
});
