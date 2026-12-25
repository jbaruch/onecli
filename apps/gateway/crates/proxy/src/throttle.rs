//! The bad-credential throttle: repeated refusals from one client address
//! block that address for a while.
//!
//! Twenty refused proxy credentials in sixty seconds from one address block
//! it for five minutes. While blocked, every proxy request from it gets a
//! 429 with `Retry-After`, before any lookup, so a guesser costs the
//! database nothing. A good credential does not reset the count: a caller
//! that holds one good token cannot use it to hide guesses.
//!
//! What counts is a guess: no credential, a credential of another family, a
//! session token whose id or secret is wrong. The right token of a session
//! that has stopped does not count ([`Refusal::Stopped`]). Sessions are
//! short, and an agent that calls on after its own ended is the ordinary
//! case, not an attack.
//!
//! The count is per gateway process, in memory. The map holds a bounded
//! number of addresses. When it is full, stale entries go first, then the
//! oldest. Losing an entry only lets a caller try again: the credential is
//! still checked on every request, so it never lets a bad one through.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use tracing::{info, warn};

const EXEMPT_PEERS_ENV: &str = "GATEWAY_THROTTLE_EXEMPT_PEERS";

/// One `GATEWAY_THROTTLE_EXEMPT_PEERS` entry: an IP address or a CIDR block,
/// stored with its host bits cleared. An address matches only within its own
/// family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cidr {
    network: IpAddr,
    prefix: u32,
}

impl Cidr {
    fn parse(entry: &str) -> Option<Self> {
        let (addr, prefix) = match entry.split_once('/') {
            Some((addr, prefix)) => (addr, Some(prefix)),
            None => (entry, None),
        };
        let addr = addr.parse::<IpAddr>().ok()?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            None => max,
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                p.parse::<u32>().ok().filter(|p| *p <= max)?
            }
            Some(_) => return None,
        };
        Some(Self {
            network: masked(addr, prefix),
            prefix,
        })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        ip.is_ipv4() == self.network.is_ipv4() && masked(ip, self.prefix) == self.network
    }
}

impl std::fmt::Display for Cidr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

/// `addr` with every bit past the first `prefix` cleared.
fn masked(addr: IpAddr, prefix: u32) -> IpAddr {
    match addr {
        IpAddr::V4(a) => {
            let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
            IpAddr::from((u32::from(a) & mask).to_be_bytes())
        }
        IpAddr::V6(a) => {
            let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
            IpAddr::from((u128::from(a) & mask).to_be_bytes())
        }
    }
}

/// Refusals in one window that block the address.
pub const LIMIT: u32 = 20;
/// The window the refusals are counted in.
pub const WINDOW: Duration = Duration::from_secs(60);
/// How long a blocked address stays blocked.
pub const BLOCK: Duration = Duration::from_secs(5 * 60);
/// The most addresses the map holds.
pub const MAX_ADDRESSES: usize = 100_000;

/// Why a proxy credential was refused. Logged and counted, never sent in
/// the answer: every kind gets the same 407.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No credential at all.
    Missing,
    /// A credential of a family that is never an agent's: a managing key,
    /// an auth key, an old workspace or organization key, anything else.
    WrongKind,
    /// A session token that did not check out: unknown or wrong secret.
    /// A guess, as far as the gateway can tell.
    Rejected,
    /// A session's own token (its id and secret check out) for a session
    /// that can no longer be used: ended, run out, its starter lost the
    /// vault, a broken profile link. Counted for the log, and never toward
    /// the block: it is not a guess, and an agent that keeps calling after
    /// its session stopped must not get every live session behind the same
    /// address refused.
    Stopped,
    /// The address was blocked, so nothing was checked.
    Throttled,
}

impl Refusal {
    pub const ALL: [Self; 5] = [
        Self::Missing,
        Self::WrongKind,
        Self::Rejected,
        Self::Stopped,
        Self::Throttled,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::WrongKind => "wrong_kind",
            Self::Rejected => "rejected",
            Self::Stopped => "stopped",
            Self::Throttled => "throttled",
        }
    }

    /// The kind for a credential the check refused, read from its family.
    pub fn of_token(token: &str) -> Self {
        use context::credentials::Family;
        match Family::of(token) {
            Family::Session => Self::Rejected,
            _ => Self::WrongKind,
        }
    }

    /// The kind for a refusal of the connect check: the right token of a
    /// stopped session is [`Self::Stopped`], anything else goes by family.
    pub fn of_refused(token: &str, refused: &crate::connect::ConnectError) -> Self {
        match refused {
            crate::connect::ConnectError::StoppedSession
            | crate::connect::ConnectError::PausedSession => Self::Stopped,
            _ => Self::of_token(token),
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    window_start: Instant,
    count: u32,
    blocked_until: Option<Instant>,
}

impl Entry {
    fn stale(&self, now: Instant) -> bool {
        match self.blocked_until {
            Some(until) => now >= until,
            None => now.duration_since(self.window_start) >= WINDOW,
        }
    }
}

pub struct Throttle {
    entries: DashMap<IpAddr, Entry>,
    max_addresses: usize,
    refused: [AtomicU64; 5],
    exempt_peers: Vec<Cidr>,
}

static THROTTLE: LazyLock<Result<Throttle, String>> = LazyLock::new(|| {
    let peers = match std::env::var(EXEMPT_PEERS_ENV) {
        Ok(peers) => peers,
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(std::env::VarError::NotUnicode(value)) => {
            return Err(format!(
                "{EXEMPT_PEERS_ENV} contains invalid UTF-8: {value:?}"
            ));
        }
    };
    let throttle = Throttle::with_exempt_peers(MAX_ADDRESSES, &peers)?;
    if !throttle.exempt_peers.is_empty() {
        let peers = throttle
            .exempt_peers
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        info!(exempt_peers = %peers, "loaded {EXEMPT_PEERS_ENV}");
    }
    Ok(throttle)
});

/// Load the process-wide throttle at startup, before serving requests.
pub fn initialize() -> anyhow::Result<()> {
    LazyLock::force(&THROTTLE)
        .as_ref()
        .map(|_| ())
        .map_err(|error| anyhow::Error::msg(error.clone()))
}

/// The process-wide throttle validated at gateway startup.
pub fn throttle() -> &'static Throttle {
    THROTTLE
        .as_ref()
        .expect("valid gateway throttle configuration")
}

impl Throttle {
    pub fn new(max_addresses: usize) -> Self {
        Self {
            entries: DashMap::new(),
            max_addresses,
            refused: Default::default(),
            exempt_peers: Vec::new(),
        }
    }

    fn with_exempt_peers(max_addresses: usize, peers: &str) -> Result<Self, String> {
        let mut throttle = Self::new(max_addresses);
        for peer in peers
            .split(',')
            .map(str::trim)
            .filter(|peer| !peer.is_empty())
        {
            let net = Cidr::parse(peer).ok_or_else(|| {
                format!(
                    "{EXEMPT_PEERS_ENV}: invalid entry {peer:?}, expected an IP address or CIDR"
                )
            })?;
            throttle.exempt_peers.push(net);
        }
        Ok(throttle)
    }

    fn is_exempt(&self, ip: IpAddr) -> bool {
        self.exempt_peers.iter().any(|net| net.contains(ip))
    }

    /// The seconds left on the address's block, or `None` when it may go on.
    pub fn blocked(&self, ip: IpAddr, now: Instant) -> Option<u64> {
        if self.is_exempt(ip) {
            return None;
        }
        let until = self.entries.get(&ip)?.blocked_until?;
        let left = until.checked_duration_since(now).filter(|d| !d.is_zero())?;
        Some(left.as_secs().max(1))
    }

    /// Log and count the refusal by kind. For peers subject to the throttle,
    /// block the address once it reaches the limit inside the window.
    pub fn refused(&self, ip: IpAddr, kind: Refusal, now: Instant) {
        self.count(kind);
        if matches!(kind, Refusal::Throttled | Refusal::Stopped) || self.is_exempt(ip) {
            return;
        }
        if !self.entries.contains_key(&ip) && self.entries.len() >= self.max_addresses {
            self.make_room(now);
        }
        let mut entry = self.entries.entry(ip).or_insert(Entry {
            window_start: now,
            count: 0,
            blocked_until: None,
        });
        if entry.stale(now) {
            *entry = Entry {
                window_start: now,
                count: 0,
                blocked_until: None,
            };
        }
        entry.count += 1;
        if entry.count >= LIMIT && entry.blocked_until.is_none() {
            entry.blocked_until = Some(now + BLOCK);
            warn!(
                client = %ip,
                refusals = entry.count,
                block_secs = BLOCK.as_secs(),
                "proxy credentials: address blocked after repeated refusals"
            );
        }
    }

    /// Refusals counted so far, by kind.
    pub fn refused_count(&self, kind: Refusal) -> u64 {
        self.refused[kind.index()].load(Ordering::Relaxed)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn count(&self, kind: Refusal) {
        let total = self.refused[kind.index()].fetch_add(1, Ordering::Relaxed) + 1;
        // The metric: one structured event per refusal, with the running
        // total for its kind, so a log pipeline can count and alert on it.
        warn!(
            metric = "proxy_credential_refused",
            kind = kind.as_str(),
            total,
            "proxy credential refused"
        );
    }

    /// Drop every stale entry. If that frees nothing, drop the oldest tenth,
    /// so a map kept full by fresh addresses pays for one scan per batch
    /// rather than one per address.
    fn make_room(&self, now: Instant) {
        self.entries.retain(|_, e| !e.stale(now));
        if self.entries.len() < self.max_addresses {
            return;
        }
        let mut by_age: Vec<(Instant, IpAddr)> = self
            .entries
            .iter()
            .map(|e| (e.value().window_start, *e.key()))
            .collect();
        let evict = (self.max_addresses / 10).max(1);
        if evict < by_age.len() {
            by_age.select_nth_unstable(evict - 1);
        }
        for (_, ip) in by_age.into_iter().take(evict) {
            self.entries.remove(&ip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The right token of a stopped session is counted for the log and
    /// never blocks the address, however often it is sent. One guess more
    /// than the limit still does.
    #[test]
    fn a_stopped_sessions_own_token_never_blocks_the_address() {
        let t = Throttle::new(10);
        let now = Instant::now();
        for _ in 0..LIMIT * 5 {
            t.refused(ip(1), Refusal::Stopped, now);
        }
        assert_eq!(t.blocked(ip(1), now), None);
        assert_eq!(t.refused_count(Refusal::Stopped), u64::from(LIMIT * 5));
        assert!(t.is_empty());
        for _ in 0..LIMIT {
            t.refused(ip(1), Refusal::Rejected, now);
        }
        assert!(t.blocked(ip(1), now).is_some());
        assert_eq!(
            Refusal::of_refused("oc_agent_x", &crate::connect::ConnectError::StoppedSession),
            Refusal::Stopped
        );
        assert_eq!(
            Refusal::of_refused("oc_agent_x", &crate::connect::ConnectError::InvalidToken),
            Refusal::Rejected
        );
    }

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, last])
    }

    #[test]
    fn exempt_entries_parse_as_masked_blocks_of_their_own_family() {
        let cidr = |entry: &str| Cidr::parse(entry).map(|c| c.to_string());
        assert_eq!(cidr("172.24.0.1").as_deref(), Some("172.24.0.1/32"));
        assert_eq!(cidr("10.0.0.3/30").as_deref(), Some("10.0.0.0/30"));
        assert_eq!(cidr("0.0.0.0/0").as_deref(), Some("0.0.0.0/0"));
        assert_eq!(cidr("fd00::1/64").as_deref(), Some("fd00::/64"));
        assert_eq!(cidr("::/0").as_deref(), Some("::/0"));
        for bad in [
            "invalid",
            "10.0.0.4/33",
            "fd00::/129",
            "10.0.0.0/",
            "10.0.0.0/+8",
            "/8",
        ] {
            assert_eq!(Cidr::parse(bad), None, "{bad}");
        }
        let all_v4 = Cidr::parse("0.0.0.0/0").unwrap();
        assert!(all_v4.contains("192.0.2.1".parse().unwrap()));
        assert!(!all_v4.contains("::ffff:192.0.2.1".parse().unwrap()));
    }

    #[test]
    fn exempt_peers_are_logged_without_using_throttle_buckets() {
        let t = Throttle::with_exempt_peers(10, " 172.24.0.1, 10.0.0.0/30, fd00::/64, , ")
            .expect("valid exempt peers");
        let now = Instant::now();
        for peer in ["172.24.0.1", "10.0.0.3", "fd00::1"] {
            let peer = peer.parse().unwrap();
            for _ in 0..LIMIT {
                t.refused(peer, Refusal::Missing, now);
            }
            assert_eq!(t.blocked(peer, now), None);
        }
        assert!(t.is_empty());
        assert_eq!(t.refused_count(Refusal::Missing), u64::from(3 * LIMIT));

        for peer in ["172.24.0.2", "10.0.0.4", "fd00:0:0:1::1"] {
            let peer = peer.parse().unwrap();
            for _ in 0..LIMIT {
                t.refused(peer, Refusal::Missing, now);
            }
            assert_eq!(t.blocked(peer, now), Some(BLOCK.as_secs()));
        }
    }

    #[test]
    fn twenty_refusals_in_the_window_block_for_five_minutes() {
        let t = Throttle::with_exempt_peers(10, "").expect("empty exempt list is valid");
        let start = Instant::now();
        for i in 0..LIMIT - 1 {
            t.refused(
                ip(1),
                Refusal::Rejected,
                start + Duration::from_secs(u64::from(i)),
            );
            assert_eq!(
                t.blocked(ip(1), start + Duration::from_secs(u64::from(i))),
                None
            );
        }
        let at = start + Duration::from_secs(30);
        t.refused(ip(1), Refusal::Missing, at);
        assert_eq!(t.blocked(ip(1), at), Some(BLOCK.as_secs()));
        // Another address is not blocked.
        assert_eq!(t.blocked(ip(2), at), None);
        // Still blocked a second before the end, free at the end.
        assert!(t
            .blocked(ip(1), at + BLOCK - Duration::from_secs(1))
            .is_some());
        assert_eq!(t.blocked(ip(1), at + BLOCK), None);
    }

    #[test]
    fn refusals_spread_past_the_window_never_block() {
        let t = Throttle::new(10);
        let start = Instant::now();
        // 19 in one window, then the window ends and the count starts over.
        for i in 0..LIMIT - 1 {
            t.refused(
                ip(1),
                Refusal::Rejected,
                start + Duration::from_secs(u64::from(i)),
            );
        }
        let later = start + WINDOW;
        for i in 0..LIMIT - 1 {
            let now = later + Duration::from_secs(u64::from(i));
            t.refused(ip(1), Refusal::Rejected, now);
            assert_eq!(t.blocked(ip(1), now), None);
        }
    }

    #[test]
    fn a_throttled_answer_is_counted_but_does_not_extend_the_block() {
        let t = Throttle::new(10);
        let start = Instant::now();
        for _ in 0..LIMIT {
            t.refused(ip(1), Refusal::Rejected, start);
        }
        let near_end = start + BLOCK - Duration::from_secs(1);
        t.refused(ip(1), Refusal::Throttled, near_end);
        assert_eq!(t.blocked(ip(1), start + BLOCK), None);
        assert_eq!(t.refused_count(Refusal::Throttled), 1);
        assert_eq!(t.refused_count(Refusal::Rejected), u64::from(LIMIT));
    }

    #[test]
    fn a_full_map_drops_stale_entries_then_the_oldest() {
        let t = Throttle::new(3);
        let start = Instant::now();
        t.refused(ip(1), Refusal::Rejected, start);
        t.refused(ip(2), Refusal::Rejected, start + Duration::from_secs(1));
        t.refused(ip(3), Refusal::Rejected, start + Duration::from_secs(2));
        // Full, nothing stale: the oldest (ip 1) goes.
        t.refused(ip(4), Refusal::Rejected, start + Duration::from_secs(3));
        assert_eq!(t.len(), 3);
        assert!(!t.entries.contains_key(&ip(1)));
        assert!(t.entries.contains_key(&ip(4)));
        // Later, all stale: one sweep empties the old ones.
        t.refused(
            ip(5),
            Refusal::Rejected,
            start + WINDOW + Duration::from_secs(10),
        );
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn a_full_map_frees_a_tenth_at_once() {
        let t = Throttle::new(20);
        let start = Instant::now();
        for i in 0..20u8 {
            t.refused(
                ip(i),
                Refusal::Rejected,
                start + Duration::from_secs(u64::from(i)),
            );
        }
        t.refused(ip(20), Refusal::Rejected, start + Duration::from_secs(20));
        // A tenth (the two oldest) went, leaving room for the next one.
        assert_eq!(t.len(), 19);
        assert!(!t.entries.contains_key(&ip(0)));
        assert!(!t.entries.contains_key(&ip(1)));
        assert!(t.entries.contains_key(&ip(2)));
    }

    #[test]
    fn a_full_map_may_drop_a_blocked_address_which_only_lets_it_try_again() {
        let t = Throttle::new(2);
        let start = Instant::now();
        for _ in 0..LIMIT {
            t.refused(ip(1), Refusal::Rejected, start);
        }
        let later = start + WINDOW + Duration::from_secs(1);
        t.refused(ip(2), Refusal::Rejected, later);
        // Full: ip 1 is blocked, so not stale, but it is the oldest. The
        // bound wins over the block. The credential is still checked on
        // every request, so this never lets a bad one through.
        t.refused(ip(3), Refusal::Rejected, later);
        assert_eq!(t.len(), 2);
        assert_eq!(t.blocked(ip(1), later), None);
    }

    #[test]
    fn the_kind_comes_from_the_family() {
        assert_eq!(Refusal::of_token("oc_agent_x_y"), Refusal::Rejected);
        assert_eq!(Refusal::of_token("not-a-onecli-token"), Refusal::WrongKind);
        assert_eq!(Refusal::of_token("oc_key_x_y"), Refusal::WrongKind);
        assert_eq!(Refusal::of_token("oc_auth_x_y"), Refusal::WrongKind);
        assert_eq!(Refusal::of_token("oc_device_x_y"), Refusal::WrongKind);
        assert_eq!(Refusal::of_token("junk"), Refusal::WrongKind);
    }
}
