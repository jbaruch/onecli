import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { checkTransfer } from "./telegram-transfer-check.mjs";

const bytes = Buffer.alloc(20 * 1024 * 1024 + 1, 7);
const sha256 = createHash("sha256").update(bytes).digest("hex");
const files = ["first", "second"].map((file_id) => ({ file_id, sha256 }));
const fixture = { bot_id: "42", files };
const handle = (id) => "onecli/" + (id === "first" ? "a" : "b").repeat(32);

test("a caller with only a bot ID verifies both downloads and acknowledges before polling", async () => {
  const trace = [];
  let busy = true;
  async function request(url, options) {
    const { origin, pathname } = new URL(url);
    assert.equal(origin, "https://api.telegram.org");
    assert.equal(options.redirect, "error");
    if (pathname === "/bot42:onecli-managed/getFile") {
      const { file_id } = JSON.parse(options.body);
      assert.equal(JSON.parse(options.body).onecli_large_video, true);
      trace.push(file_id);
      if (file_id === "second" && busy) {
        busy = false;
        return Response.json({ ok: false }, { status: 409 });
      }
      return Response.json({
        ok: true,
        result: { file_size: bytes.length, file_path: handle(file_id) },
      });
    }
    if (pathname === "/bot42:onecli-managed/getUpdates") {
      trace.push("poll");
      return Response.json({ ok: true, result: [] });
    }
    const id = files.find(
      ({ file_id }) =>
        pathname === "/file/bot42:onecli-managed/" + handle(file_id),
    )?.file_id;
    assert.ok(id);
    trace.push(options.method + " " + id);
    return options.method === "GET"
      ? new Response(bytes, {
          headers: { "content-length": String(bytes.length) },
        })
      : new Response(null, { status: 204 });
  }
  await checkTransfer(fixture, request);
  assert.deepEqual(trace, [
    "first",
    "second",
    "GET first",
    "DELETE first",
    "second",
    "GET second",
    "DELETE second",
    "poll",
  ]);
});

test("a corrupt download stays unacknowledged", async () => {
  const methods = [];
  await assert.rejects(
    checkTransfer(fixture, async (_url, options) => {
      methods.push(options.method);
      if (methods.length === 2) return new Response(null, { status: 409 });
      if (options.method === "GET")
        return new Response(Buffer.alloc(bytes.length), {
          headers: { "content-length": String(bytes.length) },
        });
      return Response.json({
        ok: true,
        result: { file_size: bytes.length, file_path: handle("first") },
      });
    }),
    /digest/i,
  );
  assert.deepEqual(methods, ["POST", "POST", "GET"]);
});

test("malformed input gives the operator safe recovery steps", () => {
  const script = fileURLToPath(
    new URL("./telegram-transfer-check.mjs", import.meta.url),
  );
  const result = spawnSync(process.execPath, [script], {
    input: "invalid-private-fixture",
    encoding: "utf8",
  });
  assert.equal(result.status, 1);
  assert.equal(result.stdout, "");
  assert.match(
    result.stderr,
    /check the fixture, OneCLI session, and local Telegram route/i,
  );
  assert.doesNotMatch(result.stderr, /private-fixture|SyntaxError/);
});
