# Trakt through the v3.1.0 vault move: authorization rehearsal

Run against the unmodified v3.1.0 planner (`vault-move/plan.ts`, `planOrganization`) with
`trakt-vault-move-plan.test.ts.txt` copied in as `trakt-rehearsal.test.ts`
(`pnpm --filter @onecli/api exec vitest run src/services/vault-move/trakt-rehearsal.test.ts`, Node 24.24.0).
Inputs model what `vault-move/load.ts` produces after a Trakt import: the import links the connection to the
workspace's OAuth config, and `load.ts` marks every connection of a workspace that has an app config as
`tiedToWorkspace` (it cannot change vault). Agent `a` is a restricted tier (blocks `t1` writes, allows the rest of
`t1`); agent `b` is trusted (allows `t1` and `t2`).

| Case                                    | Plan                           | Resulting permissions                                                                   |
| --------------------------------------- | ------------------------------ | --------------------------------------------------------------------------------------- |
| D. Identical grants, tied               | one vault, no merge, 0 changed | `t1 *` allow (identical to before)                                                      |
| A. Distinct groups share `t1`, tied     | **merged**, 2 made ask         | `t1 sync:write` **block → allow+approval**, `t1 *` allow, `t2 *` allow → allow+approval |
| B. Same, untied                         | merged, 2 made ask             | same as A (tying does not change the outcome here)                                      |
| C. Disjoint connections per group, tied | **merged**, 3 made ask         | every row allow+approval, including `a`'s block                                         |

## Result

Equivalence is proven only when the groups already hold identical grants (D). When distinct agent groups hold
different grants on Trakt connections, the v3.1 move merges the workspace into one vault: nonshared rows become
approval-required allows, and a restricted tier's **block becomes an approval-gated allow**. That is a real
weakening of a hard block to a human gate (no silent access is gained, but the block is lost), and it is
upstream behavior, not something this fork changes. It also applies to any provider once the workspace has an app
config, so importing Trakt makes it reachable for every connection of that workspace.

## Gate before the owner runs the move on the Mini

1. Run `vault-move.mjs` as a dry run (no `--apply`) on the restored rehearsal copy first.
2. Proceed only if the plan reports `permissionsMadeAsk: 0` for every workspace, or the owner accepts each listed
   block-to-approval conversion in writing.
3. Otherwise align the agent groups' grants (same rows for every agent that shares the workspace) before the move, and
   re-run the dry run. Re-check the destructive-write and Trakt-injection rules after the move.

Not covered: a database-backed run through `apply.ts` (no Docker/Postgres was available in this checkout) and live
provider behavior.
