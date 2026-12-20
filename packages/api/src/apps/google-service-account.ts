import { createSign } from "crypto";
import type { OAuthExchangeResult } from "./types";

export const GOOGLE_TOKEN_URL = "https://oauth2.googleapis.com/token";
export const CLOUD_PLATFORM_SCOPE =
  "https://www.googleapis.com/auth/cloud-platform";

const signJwt = (privateKey: string, clientEmail: string): string => {
  const now = Math.floor(Date.now() / 1000);
  const header = { alg: "RS256", typ: "JWT" };
  const claims = {
    iss: clientEmail,
    sub: clientEmail,
    aud: GOOGLE_TOKEN_URL,
    scope: CLOUD_PLATFORM_SCOPE,
    iat: now,
    exp: now + 3600,
  };

  const b64Header = Buffer.from(JSON.stringify(header)).toString("base64url");
  const b64Claims = Buffer.from(JSON.stringify(claims)).toString("base64url");
  const unsigned = `${b64Header}.${b64Claims}`;

  const sign = createSign("RSA-SHA256");
  sign.update(unsigned);
  const signature = sign.sign(privateKey, "base64url");

  return `${unsigned}.${signature}`;
};

/**
 * Exchanges a Google service account's key for an access token: an RS256 JWT
 * for the cloud-platform scope, at Google's token endpoint. What the account
 * may reach is its IAM grants'; the gateway re-mints from the stored key.
 */
export const exchangeServiceAccount = async (
  fields: Record<string, string>,
): Promise<OAuthExchangeResult> => {
  const { privateKey, clientEmail, projectId } = fields;
  if (!privateKey || !clientEmail) {
    throw new Error("Service account email and private key are required");
  }
  if (!projectId) {
    throw new Error("GCP Project ID is required");
  }

  const jwt = signJwt(privateKey, clientEmail);

  const tokenRes = await fetch(GOOGLE_TOKEN_URL, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({
      grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
      assertion: jwt,
    }),
  });

  if (!tokenRes.ok) {
    const body = (await tokenRes.json().catch(() => ({}))) as {
      error_description?: string;
    };
    throw new Error(
      body.error_description ??
        `Service account token exchange failed: ${tokenRes.status}`,
    );
  }

  const tokenData = (await tokenRes.json()) as {
    access_token?: string;
    expires_in?: number;
    error?: string;
    error_description?: string;
  };

  if (tokenData.error || !tokenData.access_token) {
    throw new Error(
      tokenData.error_description ?? "Failed to obtain access token",
    );
  }

  const expiresAt = tokenData.expires_in
    ? Math.floor(Date.now() / 1000) + tokenData.expires_in
    : undefined;

  return {
    credentials: {
      type: "service_account",
      access_token: tokenData.access_token,
      private_key: privateKey,
      client_email: clientEmail,
      project_id: projectId,
      expires_at: expiresAt,
    },
    scopes: [CLOUD_PLATFORM_SCOPE],
    metadata: {
      quotaProjectId: projectId,
      username: clientEmail,
    },
  };
};
