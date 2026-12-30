// Run through the dedicated test bot's existing OneCLI session.
import { createHash } from "node:crypto";
import { json } from "node:stream/consumers";

class CheckFailure extends Error {}

function check(condition, message) {
  if (!condition) throw new CheckFailure(message);
}

export async function checkTransfer({ bot_id, files }, request = fetch) {
  check(
    typeof bot_id === "string" &&
      /^[1-9]\d*$/.test(bot_id) &&
      Array.isArray(files) &&
      files.length === 2 &&
      files.every(
        (f) =>
          typeof f?.file_id === "string" &&
          f.file_id.length > 0 &&
          /^[a-f0-9]{64}$/.test(f.sha256),
      ) &&
      files[0].file_id !== files[1].file_id,
    "Supply a numeric bot ID and two distinct file IDs with SHA-256 digests",
  );
  const bot = `bot${bot_id}:onecli-managed`;
  const call = (path, options) =>
    request(`https://api.telegram.org/${path}`, {
      ...options,
      redirect: "error",
      signal: AbortSignal.timeout(900_000),
    });
  const getFile = ({ file_id }) =>
    call(`${bot}/getFile`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ file_id, onecli_large_video: true }),
    });

  async function verifyAndAck(reply, fixture) {
    check(reply.status === 200, "getFile failed");
    const { ok, result } = await reply.json();
    check(
      ok === true && /^onecli\/[0-9a-f]{32}$/.test(result?.file_path),
      "Expected a gateway download handle",
    );
    const size = result.file_size;
    check(
      Number.isSafeInteger(size) && size > 20 * 1024 * 1024,
      "Expected a file above 20 MiB",
    );
    const path = `file/${bot}/${result.file_path}`;
    const body = await call(path, { method: "GET" });
    check(
      body.status === 200 &&
        body.headers.get("content-length") === String(size),
      "Unexpected download response or size",
    );
    let count = 0;
    const digest = createHash("sha256");
    for await (const chunk of body.body) {
      count += chunk.length;
      digest.update(chunk);
    }
    check(
      count === size && digest.digest("hex") === fixture.sha256,
      "Download size or digest mismatch",
    );
    const ack = await call(path, { method: "DELETE" });
    check(ack.status === 204, "Download acknowledgment failed");
  }

  const replies = await Promise.all(files.map(getFile));
  const busy = replies.findIndex((r) => r.status === 409);
  check(busy !== -1, "Expected a conflict between overlapping downloads");
  await replies[busy].body?.cancel();
  await verifyAndAck(replies[1 - busy], files[1 - busy]);
  await verifyAndAck(await getFile(files[busy]), files[busy]);

  const poll = await call(`${bot}/getUpdates?limit=1&timeout=0`, {
    method: "GET",
  });
  check(poll.ok, "Polling failed after download");
  const batch = await poll.json();
  check(
    batch.ok === true && Array.isArray(batch.result),
    "Expected an update batch",
  );
}

if (import.meta.main) {
  try {
    await checkTransfer(await json(process.stdin));
    console.log("Both downloads verified and acknowledged. Polling resumed.");
  } catch (error) {
    console.error(
      error instanceof CheckFailure
        ? error.message
        : "Telegram transfer check failed. Check the fixture, OneCLI session, and local Telegram route.",
    );
    process.exitCode = 1;
  }
}
