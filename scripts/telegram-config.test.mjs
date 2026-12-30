import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { once } from "node:events";
import { fileURLToPath } from "node:url";
import { test } from "node:test";

const cwd = fileURLToPath(new URL("../docker/", import.meta.url));

test("the rendered Telegram stack connects two distinct addresses to the shared mount", () => {
  const config = JSON.parse(
    execFileSync(
      "docker",
      [
        "compose",
        "--env-file",
        "/dev/null",
        "-f",
        "docker-compose.yml",
        "-f",
        "docker-compose.build.yml",
        "-f",
        "docker-compose.telegram.yml",
        "--profile",
        "telegram",
        "config",
        "--format",
        "json",
      ],
      {
        cwd,
        env: {
          PATH: process.env.PATH,
          HOME: process.env.HOME,
          TELEGRAM_BOT_ID: "123456789",
          SECRET_ENCRYPTION_KEY: "fixture",
          BETTER_AUTH_SECRET: "fixture",
          CREDENTIAL_PEPPER_SECRET: "fixture",
          GATEWAY_INTERNAL_SECRET: "fixture",
        },
      },
    ),
  );
  const gateway = config.services.gateway;
  const server = config.services["telegram-bot-api"];
  assert.equal(gateway.environment.ONECLI_TELEGRAM_LOCAL_BOT_ID, "123456789");
  assert.equal(
    gateway.networks["telegram-private"].ipv4_address,
    "172.30.251.3",
  );
  assert.equal(
    server.networks["telegram-private"].ipv4_address,
    "172.30.251.2",
  );
  assert.ok(gateway.group_add.includes("10001"));
  for (const service of [gateway, server]) {
    assert.ok(
      service.volumes.some(
        (v) =>
          v.source === "telegram-downloads" &&
          v.target === "/var/lib/telegram/downloads",
      ),
    );
  }
});

test("the supervisor propagates failures with an actionable diagnostic", () => {
  for (const code of [0, 23]) {
    const result = spawnSync(
      "bash",
      [
        "./telegram-supervisor.sh",
        "sh",
        "-c",
        `echo synthetic-token; echo synthetic-token >&2; exit ${code}`,
      ],
      { cwd, encoding: "utf8" },
    );
    assert.equal(result.status, code);
    assert.equal(result.stdout, "");
    assert.doesNotMatch(result.stderr, /synthetic-token/);
    if (code) assert.match(result.stderr, /Check the listener address/);
    else assert.equal(result.stderr, "");
  }
});

test("a failed TERM is reported and the supervisor still returns the child's status", () => {
  const result = spawnSync(
    "bash",
    [
      "-c",
      `
        kill() {
          if [ "$1" = -TERM ]; then return 1; fi
          command kill "$@"
        }
        . ./telegram-supervisor.sh
      `,
      "supervisor",
      "sh",
      "-c",
      'kill -TERM "$PPID"; sleep 0.2; exit 37',
    ],
    { cwd, encoding: "utf8", timeout: 5000 },
  );
  assert.equal(result.status, 37);
  assert.match(result.stderr, /Failed to send TERM/);
  assert.match(result.stderr, /Check the listener address/);
});

test("container shutdown lets the server flush before the supervisor exits", async () => {
  const child = spawn(
    "bash",
    [
      "./telegram-supervisor.sh",
      process.execPath,
      "-e",
      `
    const fs = require("node:fs");
    process.on("SIGTERM", () => {
      fs.writeSync(3, "flushed");
      process.exit(0);
    });
    setTimeout(() => process.exit(1), 5000);
    fs.writeSync(3, "ready");
  `,
    ],
    { cwd, stdio: ["ignore", "ignore", "pipe", "pipe"] },
  );
  const closed = once(child, "close");
  const pipe = child.stdio[3];
  const [ready] = await once(pipe, "data");
  assert.equal(ready.toString(), "ready");
  const flushed = once(pipe, "data");
  child.kill("SIGTERM");
  assert.equal((await flushed)[0].toString(), "flushed");
  assert.deepEqual(await closed, [0, null]);
});

test("the Bot API reserves slots and remaining bytes across active downloads", () => {
  const dir = mkdtempSync(join(tmpdir(), "telegram-downloads-"));
  try {
    const binary = join(dir, "test");
    execFileSync(
      "c++",
      [
        "-std=c++17",
        "../scripts/fixtures/telegram-downloads.cpp",
        "-o",
        binary,
      ],
      { cwd },
    );
    execFileSync(binary);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
