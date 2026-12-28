import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

test("the gateway has its own address on Telegram's private network", () => {
  const overlay = readFileSync(
    new URL("../docker/docker-compose.telegram.yml", import.meta.url),
    "utf8",
  );
  assert.match(overlay, /telegram-private:\n +ipv4_address: 172\.30\.251\.3\b/);
});

test("the server gates downloadFile on TDLib's pending queries", () => {
  const patch = readFileSync(
    new URL("../docker/telegram.patch", import.meta.url),
    "utf8",
  );
  assert.match(
    patch,
    /if \(!file_download_listeners_\.empty\(\)\) \{\n\+ +return fail_query\(409,[\s\S]*?file_download_listeners_\[file_id\]\.push_back[\s\S]*?make_object<td_api::downloadFile>/,
  );
});
