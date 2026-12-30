//! One-shot bootstrap for the dedicated Telegram container. No agent session,
//! bot token, CA, or HTTP request is involved in starting the server.

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use anyhow::{anyhow, ensure, Context, Result};
use crypto::{owners, CryptoService};
use db::SecretRow;
use secret::Secret;

// nanoclaw-host-telegram. Neither the vault nor the executable is selectable.
const VAULT: &str = "zhelptyuxvvemlyg";
const API_ID: &str = "Telegram api_id";
const API_HASH: &str = "Telegram api_hash";

pub(super) async fn launch() -> Result<()> {
    super::no_core_dumps().context("disabling core dumps")?;
    // Database, key parsing and decrypt errors can include untrusted text.
    // Drop the entire error chain before main's error printer sees it.
    let (id, hash) = credentials()
        .await
        .map_err(|_| anyhow!("cannot read Telegram app credentials"))?;
    let mut supervisor = Command::new("/usr/local/bin/telegram-supervisor");
    configure(&mut supervisor, &id, &hash)?;
    // Honor the shared group modes requested by TDLib on the download mount.
    unsafe { libc::umask(0o007) };
    Err(supervisor.exec()).context("cannot start Telegram Bot API supervisor")
}

async fn credentials() -> Result<(Secret, Secret)> {
    let crypto = CryptoService::from_base64_keys(
        &std::env::var("SECRET_ENCRYPTION_KEY")?,
        std::env::var(crypto::OLD_KEYS_SETTING).ok().as_deref(),
    )?;
    let pool = db::create_pool(&std::env::var("DATABASE_URL")?).await?;
    let org = db::find_organization_id_by_workspace(&pool, VAULT)
        .await?
        .context("missing vault")?;
    let rows = db::find_secrets_by_workspace(&pool, VAULT).await?;
    pool.close().await;
    let id = read(&rows, API_ID, &org, &crypto).await?;
    let hash = read(&rows, API_HASH, &org, &crypto).await?;
    Ok((id, hash))
}

async fn read(rows: &[SecretRow], name: &str, org: &str, crypto: &CryptoService) -> Result<Secret> {
    // The gateway query excludes disabled and deleted rows. Refuse ambiguity
    // before inspecting the source, including duplicate external references.
    let mut matches = rows
        .iter()
        .filter(|row| row.workspace_id.as_deref() == Some(VAULT) && row.name == name);
    let row = matches.next().context("missing service")?;
    ensure!(matches.next().is_none(), "ambiguous service");
    ensure!(row.value_source == "inline", "expected an inline service");
    let encrypted = row.encrypted_value.as_deref().context("missing value")?;
    let owner = owners::SECRET_VALUE.owner(org, &row.id);
    crypto.decrypt(encrypted, &owner).await
}

fn configure(supervisor: &mut Command, id: &Secret, hash: &Secret) -> Result<()> {
    let id = id.expose();
    let hash = hash.expose();
    ensure!(
        id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<i32>().is_ok_and(|n| n > 0),
        "invalid Telegram API ID"
    );
    ensure!(
        !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Telegram API hash"
    );
    // The supervisor inherits stderr for its fixed diagnostic and redirects
    // the server's stderr before starting it.
    supervisor.args([
        "/usr/local/bin/telegram-bot-api",
        "--local",
        "--http-ip-address=172.30.251.2",
        "--dir=/var/lib/telegram",
        "--temp-dir=/var/lib/telegram",
        "--files-dir=/var/lib/telegram/downloads",
        "--memory-verbosity=0",
    ]);
    supervisor
        .env_clear()
        .env("TELEGRAM_API_ID", id)
        .env("TELEGRAM_API_HASH", hash)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_unique_vault_services_decrypt_with_their_own_row_and_organization() {
        use base64::Engine;
        let key = base64::engine::general_purpose::STANDARD.encode([7; 32]);
        let crypto = CryptoService::from_base64_key(&key).unwrap();
        let mut row = SecretRow {
            id: "id".into(),
            workspace_id: Some(VAULT.into()),
            name: API_ID.into(),
            value_source: "inline".into(),
            encrypted_value: Some(
                crypto
                    .encrypt("12345678", &owners::SECRET_VALUE.owner("org", "id"))
                    .await
                    .unwrap(),
            ),
            ..Default::default()
        };
        let rows = std::slice::from_ref(&row);
        assert_eq!(
            read(rows, API_ID, "org", &crypto).await.unwrap(),
            "12345678"
        );
        assert!(read(rows, API_HASH, "org", &crypto).await.is_err());
        assert!(read(rows, API_ID, "other", &crypto).await.is_err());
        let mut rows = vec![
            row,
            SecretRow {
                name: API_ID.into(),
                workspace_id: Some(VAULT.into()),
                ..Default::default()
            },
        ];
        assert!(read(&rows, API_ID, "org", &crypto).await.is_err());
        row = rows.remove(0);
        row.workspace_id = Some("other".into());
        assert!(read(&[row], API_ID, "org", &crypto).await.is_err());
    }

    #[test]
    fn supervisor_receives_only_app_values_and_fixed_server_command() {
        let mut child = Command::new("/bin/sh");
        child.env("SECRET_ENCRYPTION_KEY", "synthetic-parent-key");
        child.args([
            "-c",
            r#"
            test "$#" = 6 || exit 4
            test "$0" = /usr/local/bin/telegram-bot-api || exit 11
            test "$1" = --local || exit 5
            test "$2" = --http-ip-address=172.30.251.2 || exit 9
            test "$3" = --dir=/var/lib/telegram || exit 6
            test "$4" = --temp-dir=/var/lib/telegram || exit 8
            test "$5" = --files-dir=/var/lib/telegram/downloads || exit 7
            test "$6" = --memory-verbosity=0 || exit 10
            test "$TELEGRAM_API_ID" = 12345678 || exit 1
            test "$TELEGRAM_API_HASH" = aabbccdd || exit 2
            test -z "${SECRET_ENCRYPTION_KEY+x}" || exit 3
        "#,
        ]);
        configure(&mut child, &"12345678".into(), &"aabbccdd".into()).unwrap();
        assert_eq!(child.get_envs().count(), 2);
        let output = child.output().unwrap();
        assert!(output.status.success());
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }

    #[test]
    fn invalid_values_never_enter_errors() {
        for (id, hash) in [
            ("0", "abc"),
            ("bad-id", "abc"),
            ("12345678", ""),
            ("12345678", "bad-hash"),
        ] {
            let err = configure(&mut Command::new("unused"), &id.into(), &hash.into()).unwrap_err();
            for value in [id, hash].iter().filter(|v| !v.is_empty()) {
                assert!(!format!("{err:?}").contains(value));
            }
        }
    }
}
