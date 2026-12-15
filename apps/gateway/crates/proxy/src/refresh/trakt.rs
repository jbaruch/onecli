//! Keep the unverified pair outside app_connections. Only the locked refresh
//! path reads it. A separate synchronous transaction survives rollback of the
//! final credential update, including failures from deferred triggers.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use crypto::{CiphertextOwner, CryptoService};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde_json::Value;
use sqlx::PgPool;
use zeroize::Zeroizing;

type Pair = (String, i64, Option<String>);

/// A single-use refresh may have succeeded without returning a usable pair.
#[derive(Debug)]
pub(super) struct UnresolvedSpend;

impl std::fmt::Display for UnresolvedSpend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unresolved Trakt spend")
    }
}

impl std::error::Error for UnresolvedSpend {}

pub(super) async fn rotate(
    pool: &PgPool,
    crypto: &CryptoService,
    org: &str,
    id: &str,
    config: &apps::RefreshConfig,
    current: &Value,
    token: &str,
) -> anyhow::Result<Pair> {
    let generation = hex::encode(digest::digest(&digest::SHA256, token.as_bytes()));
    let row = format!("{id}:{generation}");
    let owner = CiphertextOwner {
        org_id: org,
        table: "trakt_rotations",
        row_id: &row,
        column: "wrapped_key",
    };
    let pair_owner = CiphertextOwner {
        column: "pair",
        ..owner
    };
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL synchronous_commit = on")
        .execute(&mut *tx)
        .await?;
    let pending: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT wrapped_key, pair FROM trakt_rotations WHERE connection_id=$1 AND generation=$2",
    )
    .bind(id)
    .bind(&generation)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((wrapped, pair)) = pending {
        let pair = pair.ok_or(UnresolvedSpend)?;
        let key = crypto.decrypt(&wrapped, &owner).await?;
        let local = CryptoService::from_base64_key(key.expose())?;
        let plaintext = local.decrypt(&pair, &pair_owner).await?;
        return Ok(serde_json::from_str(plaintext.expose())?);
    }

    // Settle KMS and reserve the spend BEFORE contacting Trakt. If the
    // process dies with an ambiguous outcome, never replay the old token.
    let mut bytes = Zeroizing::new([0u8; 32]);
    SystemRandom::new()
        .fill(bytes.as_mut())
        .map_err(|_| anyhow::anyhow!("random key unavailable"))?;
    let key = Zeroizing::new(STANDARD.encode(bytes.as_slice()));
    let local = CryptoService::from_base64_key(&key)?;
    let wrapped = crypto.encrypt(&key, &owner).await?;
    let reservation = sqlx::query(
        "INSERT INTO trakt_rotations (connection_id,generation,wrapped_key)
        VALUES ($1,$2,$3) ON CONFLICT (connection_id) DO UPDATE
        SET generation=$2, wrapped_key=$3, pair=NULL WHERE trakt_rotations.generation <> $2",
    )
    .bind(id)
    .bind(&generation)
    .bind(&wrapped)
    .execute(&mut *tx)
    .await?;
    anyhow::ensure!(
        reservation.rows_affected() == 1,
        "Trakt spend already reserved"
    );
    tx.commit().await?;

    let pair = match apps::refresh_access_token(config, token, None, None, current).await {
        Ok(pair) => pair,
        Err(error) if error.is::<apps::CredentialRevoked>() => {
            // Only a permanent refusal rules out a successful rotation.
            sqlx::query("DELETE FROM trakt_rotations WHERE connection_id=$1 AND wrapped_key=$2")
                .bind(id)
                .bind(&wrapped)
                .execute(pool)
                .await?;
            return Err(error);
        }
        // A proxy error, timeout or unusable reply can follow consumption.
        // Keep the reservation even if the operator reimports the same token.
        Err(_) => return Err(UnresolvedSpend.into()),
    };
    // The detached task retains the only copy until a durable write succeeds.
    // Retrying the same ciphertext is safe even after a lost commit reply.
    let plaintext = Zeroizing::new(serde_json::json!(pair).to_string());
    let encrypted = loop {
        if let Ok(value) = local.encrypt(&plaintext, &pair_owner).await {
            break value;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    };
    loop {
        let result: Result<_, sqlx::Error> = async {
            let mut journal = pool.begin().await?;
            sqlx::query("SET LOCAL synchronous_commit = on")
                .execute(&mut *journal)
                .await?;
            let update = sqlx::query(
                "UPDATE trakt_rotations SET pair=$1 WHERE connection_id=$2 AND wrapped_key=$3",
            )
            .bind(&encrypted)
            .bind(id)
            .bind(&wrapped)
            .execute(&mut *journal)
            .await?;
            journal.commit().await?;
            Ok(update.rows_affected())
        }
        .await;
        match result {
            Ok(1) => return Ok(pair),
            Ok(_) => anyhow::bail!("Trakt connection removed or replaced"),
            Err(_) => {
                tracing::warn!(connection_id = id, "retrying Trakt recovery write");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
    }
}
