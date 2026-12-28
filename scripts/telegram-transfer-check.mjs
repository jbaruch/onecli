// Run inside the disposable test stack as a gateway-equivalent UID.
// Input is one JSON object on stdin. The token and returned path stay in process.
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { stat } from "node:fs/promises";
import { resolve } from "node:path";
import { json } from "node:stream/consumers";

class CheckFailure extends Error {}

function check(condition, message) {
  if (!condition) throw new CheckFailure(message);
}

async function run() {
  const { token, files } = await json(process.stdin);
  check(
    /^\d+:[\w-]+$/.test(token) &&
      Array.isArray(files) &&
      files.length === 2 &&
      files.every(
        (f) =>
          typeof f.file_id === "string" &&
          f.file_id.length > 0 &&
          /^[a-f0-9]{64}$/.test(f.sha256),
      ) &&
      files[0].file_id !== files[1].file_id,
    "Invalid test fixture",
  );
  check(
    process.getuid() !== 0 &&
      process.getuid() !== 10001 &&
      process.getgroups().includes(10001),
    "Run as a distinct non-root UID with GID 10001",
  );

  // Bypass the gateway's own staging lock so a 409 exercises the server.
  const getFile = ({ file_id }) =>
    fetch(`http://172.30.251.2:8081/bot${token}/getFile`, {
      method: "POST",
      redirect: "error",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ file_id }),
      signal: AbortSignal.timeout(600_000),
    });
  const replies = await Promise.all(files.map(getFile));
  check(
    replies.some((r) => r.status === 200) &&
      replies.some((r) => r.status === 409),
    "Expected one completed getFile and one concurrent conflict",
  );
  const busy = replies.findIndex((r) => r.status === 409);
  const winner = 1 - busy;
  const conflict = await replies[busy].json();
  check(
    conflict.description === "Conflict: another download is active",
    "Unexpected conflict",
  );
  const { result } = await replies[winner].json();
  const path = resolve(result.file_path);
  check(
    path.startsWith(`/var/lib/telegram/downloads/${token}/`),
    "Unexpected download directory",
  );
  const info = await stat(path);
  check(
    info.isFile() &&
      info.uid === 10001 &&
      info.gid === 10001 &&
      (info.mode & 0o007) === 0,
    "Unexpected file ownership or other-user permissions",
  );
  check(
    info.size === result.file_size && info.size > 20 * 1024 * 1024,
    "Unexpected download size",
  );
  const digest = createHash("sha256");
  for await (const chunk of createReadStream(path)) digest.update(chunk);
  check(
    digest.digest("hex") === files[winner].sha256,
    "Downloaded bytes differ from fixture",
  );
  const retry = await getFile(files[busy]);
  check(retry.ok, "The staging slot stayed busy after completion");
}

// Never print an exception from fetch, JSON parsing or a filesystem operation:
// it can include a token-bearing URL, path or a fragment of the fixture.
try {
  await run();
  console.log(
    "Concurrent getFile, slot reuse and cross-UID download verified.",
  );
} catch (error) {
  console.error(
    error instanceof CheckFailure
      ? error.message
      : "Telegram transfer check failed while reading the fixture, server or shared file.",
  );
  process.exitCode = 1;
}
