use std::ffi::OsStr;
use std::process::{Command, Output};
use std::sync::Arc;
use std::time::Duration;

use server::{GatewayServer, Stores};

const SETTING: &str = "GATEWAY_THROTTLE_EXEMPT_PEERS";
const CHILD: &str = "ONECLI_TEST_THROTTLE_STARTUP_CHILD";

fn start_with(peers: impl AsRef<OsStr>) -> Output {
    // Each launch gets a fresh throttle and its own environment.
    Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", "start_gateway", "--nocapture"])
        .env(CHILD, "1")
        .env(SETTING, peers)
        .env_remove("GATEWAY_CA_KEY")
        .env_remove("GATEWAY_CA_CERT")
        .output()
        .expect("run gateway constructor in a child process")
}

#[test]
fn invalid_exempt_entry_fails_startup() {
    for entry in ["invalid", "10.0.0.4/33", "'172.24.0.1'"] {
        let output = start_with(format!("172.24.0.2, {entry}"));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "startup accepted {entry:?}");
        assert!(
            stderr.contains(SETTING) && stderr.contains(entry),
            "{stderr}"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("loaded GATEWAY_THROTTLE"));
    }
}

#[cfg(unix)]
#[test]
fn non_unicode_exempt_list_fails_startup() {
    use std::os::unix::ffi::OsStrExt;

    let output = start_with(OsStr::from_bytes(b"172.24.0.1,\xff"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains(SETTING) && stderr.contains("invalid UTF-8"),
        "{stderr}"
    );
}

#[test]
fn effective_exempt_list_is_logged_once_at_info() {
    let output = start_with("172.24.0.1, 10.0.0.3/30, fd00::/64");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut logs = stdout.lines().filter(|line| line.contains(SETTING));
    let log = logs.next().expect("startup exempt list was logged");
    assert!(log.contains(" INFO "), "{log}");
    assert!(
        log.contains("172.24.0.1/32, 10.0.0.0/30, fd00::/64"),
        "{log}"
    );
    assert!(logs.next().is_none(), "{stdout}");
}

#[tokio::test]
async fn start_gateway() -> anyhow::Result<()> {
    if std::env::var_os(CHILD).is_none() {
        return Ok(());
    }

    tracing_subscriber::fmt().with_ansi(false).init();
    ca::install_crypto_provider();
    let data_dir =
        std::env::temp_dir().join(format!("onecli-throttle-test-{}", std::process::id()));
    std::fs::create_dir(&data_dir)?;
    let ca = ca::CertificateAuthority::load_or_generate(&data_dir).await;
    std::fs::remove_dir_all(data_dir)?;
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let _server = GatewayServer::new(
        ca?,
        0,
        Arc::new(proxy::test_support::engine_with_pepper(
            &pool,
            Duration::from_secs(1),
        )),
        Arc::new(external_source::ExternalSourceService::new(vec![], pool)),
        Stores {
            cache: cache::in_memory(),
            approvals: approval::in_memory(),
            flush_signal: cache::flush::none(),
        },
        dbproxy::parse_pool::ParsePool::new()?,
    )?;
    Ok(())
}
