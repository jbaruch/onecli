# Trakt authorization through the v3.1.0 vault move

The rehearsal uses the unmodified v3.1.0 planner. Each Trakt connection is tied to the workspace when its OAuth
config lives there, as in `vault-move/load.ts`. Agent `a` blocks `write_sync` on `t1` and allows other `t1`
requests. Agent `b` has broader grants. The fixture uses the persisted `connection` rule target and the Trakt
catalog's `write_sync` tool.

| Grants               | Planner result               | Gateway decision for agent `a` after the move           |
| -------------------- | ---------------------------- | ------------------------------------------------------- |
| Shared `t1`, tied    | One merged vault, 2 new asks | `t1` sync write asks, `t1` read allows, `t2` write asks |
| Shared `t1`, untied  | One merged vault, 2 new asks | Same decisions as the tied case                         |
| Disjoint, tied       | One merged vault, 3 new asks | `t1` sync write and read ask, `t2` write asks           |
| Identical `t1`, tied | One vault, 0 new asks        | `t1` sync write and read stay allowed                   |

The gateway regression assembles and evaluates the planner's recorded rows using the production policy engine.
It verifies that a hard block on `POST /sync/history` becomes approval-required in the merged cases, and
that the whole-connection approval for `t2` covers `POST /checkin` while leaving sibling `t3` alone.
The merge weakens a hard block to a human decision. The v3.1.0 migration owns that behavior.

## Reproduce

1. Copy `trakt-vault-move-plan.test.ts.txt` into a disposable v3.1.0 checkout as
   `packages/api/src/services/vault-move/trakt-rehearsal.test.ts`.
2. Set `TRAKT_REHEARSAL_FIXTURE` to the absolute path of `trakt-vault-move-fixture.json` in this checkout.
   Run `pnpm --filter @onecli/api exec vitest run src/services/vault-move/trakt-rehearsal.test.ts`
   in the v3.1.0 checkout. It compares the planner output with the committed fixture.
3. Run `cargo test --manifest-path apps/gateway/Cargo.toml -p policy-engine trakt_vault_move_permissions`
   in this checkout.

## Gate before the owner runs the move on the Mini

1. Run `vault-move.mjs` as a dry run on the restored rehearsal copy.
2. Fail the gate if any workspace reports a nonzero `permissionsMadeAsk`. A hard block becoming
   approval-required fails equivalence. Resolve the migration differences on the restored copy while
   preserving the Dec 11 grants, then rerun the dry run.
3. Compare the migrated tier policies against the Dec 11 least-privilege grants on the restored copy.
   Proceed only when all decisions are equivalent, including approval requirements. A zero
   `permissionsMadeAsk` count alone is insufficient. See [NanoClaw #1954](https://github.com/jbaruch/nanoclaw/issues/1954).
4. Re-check destructive-write and Trakt injection rules after the move.

The regression covers planner output and gateway evaluation. A database-backed run through `apply.ts` and live
provider requests remain outside this rehearsal.
