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

1. Copy `vault-gate.ts.txt` as `packages/api/src/services/vault-move/vault-gate.ts` and `trakt-vault-move-plan.test.ts.txt` into a disposable v3.1.0 checkout as
   `packages/api/src/services/vault-move/trakt-rehearsal.test.ts`.
2. Set `TRAKT_REHEARSAL_FIXTURE` to the absolute path of `trakt-vault-move-fixture.json` in this checkout.
   Run `pnpm --filter @onecli/api exec vitest run src/services/vault-move/trakt-rehearsal.test.ts`
   in the v3.1.0 checkout. It compares the planner output with the committed fixture.
3. Run `cargo test --manifest-path apps/gateway/Cargo.toml -p policy-engine trakt_vault_move_permissions`
   in this checkout.

## Mandatory gate before apply

Run this on the restored rehearsal copy and again against the frozen production database immediately before apply. Keep writers stopped through apply. Use the unmodified OSS v3.1.0 checkout, its generated Prisma client, and the default vault move without optional item flags. Run from its root with the intended database selected privately. Set `REHEARSAL` to this branch's absolute `docs/migration-rehearsals` directory. Restrict report access to the operator and owner. Rule conditions can contain private values.

1. Dry run `node apps/api-server/dist/vault-move.mjs`. Stop on any refusal. Keep the full dry run for comparison.
2. Copy the two read-only helpers beside the pinned planner in the disposable checkout. Run the check with no previous acceptance.

   ```sh
   umask 077
   unset OWNER_ACCEPTED_VAULT_SHA256
   for name in vault-gate check-vault-move; do
     cp "$REHEARSAL/$name.ts.txt" "packages/api/src/services/vault-move/$name.ts" || exit 1
   done
   pnpm --filter @onecli/api exec tsx src/services/vault-move/check-vault-move.ts
   ```

3. Compare each agent’s published grants in first-match order with the planned permission list. The check reports any sequence difference, including harmless reorderings of disjoint rules. Look for allows moved ahead of overlapping blocks. The check also lists each non-unanimous decision for merged workspaces and vault attachments, including source rule IDs, holders, agents missing that decision, targets, conditions, limits and the resulting permission. Review every block becoming allow-with-approval and every newly accessible resource. It also flags narrower changes such as allow becoming ask. Review against the Dec 11 grants for **all** tiers. Reconcile the list with the dry run. Multiple sources can collapse to one ask. A zero count alone cannot prove equivalence.
4. **Stop on any error, missing scope, unexplained difference, refusal or nonempty list.** Resolve differences on the restored copy and repeat. The only exception for a listed change is explicit owner acceptance of every entry for the exact report digest. Record the owner, time, report, digest and scope of acceptance in the private change record. Only then set `OWNER_ACCEPTED_VAULT_SHA256` to the approved digest for the final check. Never auto-populate it. A different digest requires fresh review. Planner refusals cannot be waived.
5. After the owner authorizes the maintenance window, use this guarded command only. A failed check skips apply.

   ```sh
   pnpm --filter @onecli/api exec tsx src/services/vault-move/check-vault-move.ts &&
     node apps/api-server/dist/vault-move.mjs --apply
   ```

6. Before cutover, recheck the migrated policies against every [NanoClaw #1954](https://github.com/jbaruch/nanoclaw/issues/1954) tier, including destructive writes and Trakt injection. Stop on differences outside the accepted list.

The regression covers planner output, the pre-apply decision and gateway evaluation. Production data and live provider requests remain outside this rehearsal.
