use crate::attributes::{
    MpReachNlri, PathAttr, PathAttrFlags, PathAttrType, as_path_attr, origin_attr,
};
use crate::flowspec::FlowSpecNLRI;
use crate::messages::BgpKeepalive;
use crate::{BgpError, Result};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// BGP TCP session management (TCP/179)
pub struct BgpSession {
    /// TCP stream to peer
    stream: Option<TcpStream>,
    /// Peer address
    peer_addr: SocketAddr,
    /// Local ASN
    local_asn: u16,
    /// Peer ASN
    peer_asn: u16,
    /// Router ID
    router_id: u32,
    /// Peer's BGP identifier, learned from OPEN (RFC 4271 §4.2)
    peer_router_id: u32,
    /// Connection state
    connected: bool,
    /// Negotiated hold time (seconds), set by send_open
    hold_time: u16,
    /// RS-AUD-019: true once OPEN has been sent (hold time is then final).
    open_sent: bool,
    /// Explicit keepalive override from config; falls back to hold/3
    keepalive_override: Option<u16>,
    /// Reconnect attempt ceiling from config (default 10)
    max_reconnect_attempts: u8,
    /// Deadline for a single socket write (test-overridable)
    write_timeout: Duration,
    /// Optional HMAC key for peer authentication
    hmac_key: Option<Vec<u8>>,
    /// F-027: receive bytes survive a cancelled `read_message()`. The session
    /// loop polls the read inside `select!`; a keepalive tick or shutdown can
    /// drop that future mid-PDU, and Tokio `read_exact` consumed bytes are lost
    /// when the future is cancelled. `read_buf` into this owned buffer is
    /// cancellation-safe: bytes appended by a completed poll stay here.
    rx_buf: Vec<u8>,
    /// Total bytes of the frame being assembled (header + body + optional
    /// HMAC tag), fixed once the 19-byte header is complete.
    rx_need: Option<usize>,
    /// Whether the peer advertised MP-BGP SAFI 133 (RFC 4760 §5).
    peer_flowspec: bool,
}

impl BgpSession {
    pub fn new(local_asn: u16, peer_asn: u16, peer_ip: IpAddr, peer_port: u16) -> Self {
        let peer_addr = SocketAddr::new(peer_ip, peer_port);
        BgpSession {
            stream: None,
            peer_addr,
            local_asn,
            peer_asn,
            router_id: 0,
            peer_router_id: 0,
            connected: false,
            hold_time: 0,
            open_sent: false,
            keepalive_override: None,
            max_reconnect_attempts: 10,
            write_timeout: WRITE_TIMEOUT,
            hmac_key: None,
            peer_flowspec: false,
            rx_buf: Vec::with_capacity(4096),
            rx_need: None,
        }
    }

    /// Construct a session with an explicitly configured local BGP Identifier.
    ///
    /// The identifier is validated before an OPEN message is transmitted.
    pub fn new_with_router_id(
        local_asn: u16,
        peer_asn: u16,
        peer_ip: IpAddr,
        peer_port: u16,
        router_id: std::net::Ipv4Addr,
    ) -> Self {
        let mut session = Self::new(local_asn, peer_asn, peer_ip, peer_port);
        session.router_id = u32::from(router_id);
        session
    }

    /// Build a session from config, carrying the optional HMAC key.
    pub fn from_config(config: &crate::config::BgpConfig) -> Self {
        let mut session = Self::new(
            config.local_asn,
            config.peer_asn,
            config.peer_ip,
            config.peer_port,
        );
        // RFC 4271 §4.2: the BGP Identifier belongs to the local speaker
        // and must be explicitly configured as a locally assigned address.
        // Never synthesize it from an ASN or a peer-specific address.
        session.router_id = config.router_id;
        if config.keepalive_time > 0 {
            session.keepalive_override = Some(config.keepalive_time);
        }
        session.max_reconnect_attempts = config.max_reconnect_attempts;
        // RFC 4271 §6.2: hold time must be known before OPEN is received so
        // validate_open can compute the negotiated minimum.
        session.hold_time = config.hold_time;
        if let Some(key) = &config.experimental_peer_shared_key {
            session.set_hmac_key(key.clone());
        }
        session
    }

    /// Connect to peer via TCP/179
    pub async fn connect(&mut self) -> Result<()> {
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(self.peer_addr))
            .await
            .map_err(|_| BgpError::Session("connect timeout".into()))?
            .map_err(BgpError::Io)?;
        stream.set_nodelay(true).map_err(BgpError::Io)?;
        // F-027: a new connection starts a new byte stream; never parse
        // leftovers from a dead peer's partially read PDU.
        self.rx_buf.clear();
        self.rx_need = None;
        self.stream = Some(stream);
        self.connected = true;
        Ok(())
    }

    /// Send OPEN message.
    ///
    /// RFC 4271 §4.2: the optional parameters field carries capability
    /// advertisements. A speaker that wants a non-default AFI/SAFI MUST
    /// advertise the corresponding MP-BGP capability (RFC 4760 §5), because
    /// a peer receiving NLRI for an unadvertised SAFI MUST treat the UPDATE
    /// as malformed. Without this, SAFI 133 FlowSpec can never be used.
    pub async fn send_open(&mut self, version: u8, hold_time: u16) -> Result<()> {
        let router_id = std::net::Ipv4Addr::from(self.router_id);
        if router_id.is_unspecified() || router_id.is_multicast() || router_id.is_broadcast() {
            return Err(BgpError::Session(
                "a locally assigned unicast IPv4 router_id is required before sending OPEN".into(),
            ));
        }
        if hold_time == 1 || hold_time == 2 {
            return Err(BgpError::Session(
                "OPEN hold time 1 or 2 is unacceptable".into(),
            ));
        }
        self.hold_time = hold_time;
        // RS-AUD-019: OPEN sent — a negotiated hold time of 0 now means
        // "hold timer disabled", not "pre-OPEN unknown".
        self.open_sent = true;
        // Capability: Multiprotocol Extensions, AFI 1 (IPv4), SAFI 133
        // (FlowSpec). Encoded as a type-2 optional parameter.
        let mut cap = Vec::with_capacity(4 + 2);
        cap.push(1); // capability code: multiprotocol
        cap.push(4); // capability length
        cap.extend_from_slice(&1u16.to_be_bytes()); // AFI IPv4
        cap.push(0); // reserved
        cap.push(133); // SAFI FlowSpec

        let mut opt_params = Vec::with_capacity(cap.len() + 2);
        opt_params.push(2); // parameter type: capability
        opt_params.push(crate::len_u8(cap.len(), "OPEN capability")?);
        opt_params.extend_from_slice(&cap);

        let msg_len = 29usize + opt_params.len();
        let length =
            u16::try_from(msg_len).map_err(|_| BgpError::Session("OPEN too large".into()))?;
        let mut buf = Vec::with_capacity(msg_len);
        buf.extend_from_slice(&[0xFFu8; 16]); // Marker
        buf.extend_from_slice(&length.to_be_bytes()); // Length
        buf.push(1); // OPEN type

        buf.push(version); // BGP version
        buf.extend_from_slice(&self.local_asn.to_be_bytes()); // My ASN
        buf.extend_from_slice(&hold_time.to_be_bytes()); // Hold time
        buf.extend_from_slice(&self.router_id.to_be_bytes()); // BGP identifier
        buf.push(crate::len_u8(opt_params.len(), "OPEN optional parameters")?); // Opt params length
        buf.extend_from_slice(&opt_params);

        self.send_raw(&buf).await
    }

    /// Send UPDATE message (FlowSpec NLRI with an action community).
    ///
    /// Wire layout per RFC 8955 §4.2.2: the FlowSpec NLRI is carried in
    /// MP_REACH_NLRI with SAFI 133. Components are <type, op/value...> as
    /// produced by [`FlowSpecNLRI::encode`].
    ///
    /// `action` MUST be present: a FlowSpec rule with no traffic-filtering
    /// action (RFC 8955 §5) is a no-op on every conforming router.
    ///
    /// The peer MUST have advertised MP-BGP AFI 1 / SAFI 133 in OPEN; call
    /// [`Self::validate_open`] before this method. RFC 4760 §5 requires the
    /// capability check before any MP_REACH_NLRI is sent.
    pub async fn send_update(
        &mut self,
        nlri: FlowSpecNLRI,
        action: crate::attributes::ExtendedCommunity,
    ) -> Result<()> {
        if !self.peer_flowspec {
            return Err(BgpError::Session(
                "peer did not advertise MP-BGP SAFI 133; call validate_open first".into(),
            ));
        }
        let encoded = nlri.encode()?;
        let mp_reach = MpReachNlri {
            afi: 1,               // IPv4
            safi: 133,            // FlowSpec
            next_hop: Vec::new(), // RFC 8955 section 4: length MUST be 0
            nlri: encoded,
        }
        .try_encode()?;
        let mp_reach_attr = PathAttr {
            flags: PathAttrFlags {
                optional: true,
                transitive: false, // RFC 4760 §3: MP_REACH_NLRI is optional non-transitive
                partial: false,
                extended_len: false,
            },
            attr_type: PathAttrType::MpReachNlri,
            value: mp_reach,
        };
        // RFC 8955 §5: the filtering action travels as a transitive
        // extended community (type 0x07 for generic traffic filtering).
        let ext_attr = PathAttr {
            flags: PathAttrFlags {
                optional: true,
                transitive: true,
                partial: false,
                extended_len: false,
            },
            attr_type: PathAttrType::ExtendedCommunities,
            value: action.encode().to_vec(),
        };
        let attrs = crate::attributes::encode_attrs(&[
            origin_attr(),
            as_path_attr(self.local_asn, self.peer_asn),
            mp_reach_attr,
            ext_attr,
        ])?;
        let total_len = 23usize + attrs.len();
        let length = u16::try_from(total_len)
            .map_err(|_| BgpError::Session(format!("UPDATE too large: {total_len}")))?;
        if length > 4096 {
            return Err(BgpError::Session(format!("UPDATE too large: {length}")));
        }
        let mut buf = Vec::with_capacity(total_len);
        buf.extend_from_slice(&[0xFFu8; 16]);
        buf.extend_from_slice(&length.to_be_bytes());
        buf.push(2); // UPDATE
        buf.extend_from_slice(&0u16.to_be_bytes()); // withdrawn routes
        let attr_len = crate::len_u16(attrs.len(), "UPDATE path attributes")?;
        buf.extend_from_slice(&attr_len.to_be_bytes());
        buf.extend_from_slice(&attrs);
        self.send_raw(&buf).await
    }

    /// Send KEEPALIVE message
    pub async fn send_keepalive(&mut self) -> Result<()> {
        let data = BgpKeepalive::encode();
        self.send_raw(&data).await
    }

    /// Send a pre-encoded BGP PDU (e.g. an RTBH announce/withdraw built by
    /// [`crate::rtbh`]). The caller supplies complete wire bytes; HMAC tagging
    /// is applied by the session when a key is configured.
    pub async fn send_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        self.send_raw(bytes).await
    }

    /// Run the keepalive timer until the stream closes.
    ///
    /// RFC 4271 §4.5: the speaker MUST send a KEEPALIVE every
    /// `keepalive_time` seconds while Established, otherwise the peer's hold
    /// timer expires and the session is torn down.
    ///
    /// ponytail: one interval task per session, no timer wheel. Upgrade path:
    /// a shared timer wheel once a node runs more than a handful of sessions.
    pub async fn run_keepalive(
        &mut self,
        keepalive_time: u16,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Result<()> {
        // RFC 4271 §4.2: a negotiated hold time of 0 disables keepalives.
        if keepalive_time == 0 {
            return Ok(());
        }
        let period = tokio::time::Duration::from_secs(keepalive_time.max(1) as u64);
        let mut ticker = tokio::time::interval(period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume the immediate first tick so the first write waits a full
        // interval after OPEN/KEEPALIVE negotiation.
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if let Err(e) = self.send_keepalive().await {
                        self.connected = false;
                        return Err(e);
                    }
                }
                change = shutdown.changed() => {
                    // Err means every sender was dropped: the task that
                    // owns shutdown is gone, so stop instead of spinning.
                    if change.is_err() || *shutdown.borrow() {
                        self.connected = false;
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Negotiated keepalive interval, derived from the accepted hold time.
    /// RFC 4271 §6.2: zero negotiated hold time means no keepalives.
    pub fn negotiated_keepalive(&self) -> u16 {
        if self.hold_time == 0 {
            return 0;
        }
        let safe_default = (self.hold_time / 3).max(1);
        self.keepalive_override
            .map(|override_secs| override_secs.min(safe_default))
            .unwrap_or(safe_default)
    }

    /// Send NOTIFICATION message
    pub async fn send_notification(&mut self, error_code: u8, error_subcode: u8) -> Result<()> {
        let mut buf = Vec::with_capacity(21);
        buf.extend_from_slice(&[0xFFu8; 16]);
        buf.extend_from_slice(&21u16.to_be_bytes());
        buf.push(3); // NOTIFICATION type
        buf.push(error_code);
        buf.push(error_subcode);
        self.send_raw(&buf).await
    }

    /// Configure an HMAC-SHA256 key for peer authentication.
    /// When set, every received message must carry a 32-byte tag
    /// appended after the message; the tag is verified in constant time.
    pub fn set_hmac_key(&mut self, key: Vec<u8>) {
        self.hmac_key = Some(key);
    }

    /// Read a BGP message from the stream
    pub async fn read_message(&mut self) -> Result<crate::messages::BgpMessage> {
        // RS-AUD-019: a negotiated hold time of zero DISABLES the BGP hold
        // timer (RFC 4271 §4.2) — an idle compliant peer must not be dropped.
        // The session loop's `select!` still watches shutdown, so a pending
        // read is cancellable. Before OPEN (hold_time still 0) a bounded
        // default keeps a stalled peer from blocking the reader forever.
        // RS-CUR-02: ONE absolute deadline governs the whole logical message.
        // Passing the duration to each stage independently gave header, body and
        // HMAC tag a fresh timeout each, so a slow peer could stretch one PDU to
        // 3x the hold time. Each stage now gets only the time left.
        let deadline = if self.hold_time == 0 && self.open_sent {
            None
        } else {
            let secs = if self.hold_time == 0 {
                90
            } else {
                self.hold_time.max(1)
            } as u64;
            Some(tokio::time::Instant::now() + tokio::time::Duration::from_secs(secs))
        };
        // Remaining time against `deadline`; `None` means unbounded.
        let remaining = || remaining_until(deadline);
        // F-027: cancellation-safe incremental reader. Bytes live in
        // self.rx_buf; read_buf() only appends on a completed poll, so a
        // future dropped mid-PDU (keepalive tick / shutdown wins the select!)
        // loses nothing and the next call resumes exactly where it left off.
        let has_hmac = self.hmac_key.is_some();
        let Self {
            stream,
            rx_buf,
            rx_need,
            hmac_key,
            ..
        } = self;
        let stream = stream
            .as_mut()
            .ok_or(BgpError::Session("not connected".into()))?;
        loop {
            if rx_need.is_none() && rx_buf.len() >= 19 {
                // Header verified in isolation; the full PDU must be present.
                // F-027 (review): a malformed header must not poison the
                // persistent buffer — clear it so a retry (or reconnect-less
                // caller) never re-verifies the same bytes forever.
                let hdr = match crate::messages::BgpHeader::verify(&rx_buf[..19]) {
                    Ok(hdr) => hdr,
                    Err(e) => {
                        rx_buf.clear();
                        *rx_need = None;
                        return Err(e);
                    }
                };
                let total = hdr.length as usize + if has_hmac { 32 } else { 0 };
                *rx_need = Some(total);
            }
            let want = rx_need.unwrap_or(19);
            if rx_buf.len() >= want {
                break;
            }
            rx_buf.reserve(want - rx_buf.len());
            let n = match remaining() {
                Some(dur) => tokio::time::timeout(dur, stream.read_buf(rx_buf))
                    .await
                    .map_err(|_| BgpError::Session("read timeout".into()))?
                    .map_err(BgpError::Io)?,
                None => stream.read_buf(rx_buf).await.map_err(BgpError::Io)?,
            };
            if n == 0 {
                return Err(BgpError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "peer closed the connection",
                )));
            }
        }
        let need = rx_need.ok_or(BgpError::Session("frame header incomplete".into()))?;
        let hdr = match crate::messages::BgpHeader::verify(&rx_buf[..19]) {
            Ok(hdr) => hdr,
            Err(e) => {
                rx_buf.clear();
                *rx_need = None;
                return Err(e);
            }
        };
        let msg_len = hdr.length as usize;
        // Every byte the header announced is present; the HMAC tag covers
        // exactly the message bytes that follow it.
        if let Some(key) = hmac_key.as_ref() {
            crate::verify_hmac(&rx_buf[..msg_len], key, &rx_buf[msg_len..need])?;
        }
        let body = if msg_len > 19 {
            Some(rx_buf[19..msg_len].to_vec())
        } else {
            None
        };
        let msg = crate::messages::BgpMessage::from_parts(hdr, body)?;
        rx_buf.drain(..need);
        *rx_need = None;
        Ok(msg)
    }

    /// Validate a received OPEN message against configured peer identity.
    /// Sends NOTIFICATION and returns Err on mismatch (RFC 4271 §6.2).
    pub async fn validate_open(&mut self, open: &crate::messages::BgpOpen) -> Result<()> {
        if open.version != 4 {
            let _ = self.send_notification(2, 1).await; // Unsupported Version
            return Err(BgpError::Session("unsupported BGP version".into()));
        }
        if open.my_asn != self.peer_asn {
            let _ = self.send_notification(2, 2).await; // Bad Peer AS
            return Err(BgpError::Session("peer ASN mismatch".into()));
        }
        if open.bgp_id == 0 {
            // RFC 4271 §8: OPEN Message Error / Bad BGP Identifier.
            let _ = self.send_notification(2, 3).await;
            return Err(BgpError::Session("peer sent zero BGP identifier".into()));
        }
        if open.hold_time != 0 && open.hold_time < 3 {
            let _ = self.send_notification(2, 6).await; // Unacceptable Hold Time
            return Err(BgpError::Session("unacceptable hold time".into()));
        }
        // RFC 4271 §6.7: collision detection. If both speakers use the same
        // identifier, the session is torn down with a NOTIFICATION.
        if open.bgp_id == self.router_id {
            let _ = self.send_notification(6, 7).await; // Connection Collision
            return Err(BgpError::Session("BGP identifier collision".into()));
        }
        // RFC 4271 §6.2: negotiated hold time is the lower of the two
        // non-zero values; zero on either side disables hold/keepalive.
        self.hold_time = match (self.hold_time, open.hold_time) {
            (0, _) | (_, 0) => 0,
            (local, peer) => local.min(peer),
        };
        // RFC 4760 §5: sending NLRI for an unadvertised SAFI is a malformed
        // UPDATE. Remember whether the peer advertised AFI 1 / SAFI 133.
        self.peer_flowspec = open
            .opt_params
            .iter()
            .any(|cap| cap.code == 1 && cap.length >= 4 && cap.value == [0, 1, 0, 133]);
        self.peer_router_id = open.bgp_id;
        Ok(())
    }

    /// Close connection
    pub async fn close(&mut self) {
        if let Some(mut stream) = self.stream.take() {
            let _ = stream.shutdown().await;
        }
        self.connected = false;
    }

    /// Is connected
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// Send raw bytes to the peer
    async fn send_raw(&mut self, buf: &[u8]) -> Result<()> {
        let hmac_tag = if let Some(key) = self.hmac_key.as_ref() {
            let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(key)
                .map_err(|_| BgpError::Session("invalid HMAC key".into()))?;
            use hmac::{KeyInit, Mac};
            mac.update(buf);
            Some(mac.finalize().into_bytes().to_vec())
        } else {
            None
        };
        let write_timeout = self.write_timeout;
        let stream = self
            .stream
            .as_mut()
            .ok_or(BgpError::Session("not connected".into()))?;
        // F-31: body+tag in ONE framed write — a failure between the two used
        // to desync the stream for the rest of the session.
        if let Some(tag) = hmac_tag {
            let mut framed = Vec::with_capacity(buf.len() + tag.len());
            framed.extend_from_slice(buf);
            framed.extend_from_slice(&tag);
            write_all_with_timeout(stream, &framed, write_timeout).await?;
        } else {
            write_all_with_timeout(stream, buf, write_timeout).await?;
        }
        Ok(())
    }

    /// Retry with exponential backoff: 1s, 2s, 4s... max 30s, up to the
    /// configured attempt ceiling (default 10).
    pub async fn retry_connect(&mut self) -> Result<()> {
        let max_attempts = self.max_reconnect_attempts.max(1);
        let mut delay = tokio::time::Duration::from_secs(1);
        let max_delay = tokio::time::Duration::from_secs(30);
        let mut attempts = 0;

        while attempts < max_attempts {
            match self.connect().await {
                Ok(()) => return Ok(()),
                Err(_) => {
                    attempts += 1;
                    if attempts >= max_attempts {
                        return Err(BgpError::Session("max reconnect attempts reached".into()));
                    }
                    tokio::time::sleep(delay).await;
                    if delay < max_delay {
                        delay *= 2;
                    }
                }
            }
        }
        Err(BgpError::Session("reconnect failed".into()))
    }
}

/// Bounded socket write; cancellation on expiry aborts a pending write.
async fn write_all_with_timeout<W: AsyncWrite + Unpin>(
    stream: &mut W,
    buf: &[u8],
    limit: Duration,
) -> Result<()> {
    tokio::time::timeout(limit, stream.write_all(buf))
        .await
        .map_err(|_| BgpError::Session("write timeout".into()))?
        .map_err(BgpError::Io)
}

impl Default for BgpSession {
    fn default() -> Self {
        BgpSession::new(65001, 174, IpAddr::from([198, 51, 100, 1]), 179)
    }
}

#[cfg(test)]
mod tests {
    use super::BgpSession;
    use crate::config::BgpConfig;

    #[test]
    fn from_config_preserves_configured_router_id() {
        let cfg = BgpConfig {
            router_id: 0x0A00_0001,
            ..BgpConfig::default()
        };
        assert_eq!(BgpSession::from_config(&cfg).router_id, 0x0A00_0001);
    }

    #[test]
    fn from_config_does_not_synthesize_router_id_when_unset() {
        let cfg = BgpConfig::default();
        assert_eq!(cfg.router_id, 0);
        assert_eq!(BgpSession::from_config(&cfg).router_id, 0);
    }

    #[tokio::test]
    async fn send_open_rejects_invalid_router_ids_before_socket_io() {
        for router_id in [0, 0xE000_0001, u32::MAX] {
            let mut session = BgpSession::new(65001, 65002, "192.0.2.2".parse().unwrap(), 179);
            session.router_id = router_id;
            let error = session.send_open(4, 90).await.unwrap_err();
            assert!(
                error.to_string().contains("unicast"),
                "router_id {router_id:#010x} should be rejected: {error}"
            );
        }
    }

    #[test]
    fn from_config_carries_keepalive_and_max_attempts() {
        let cfg = BgpConfig {
            keepalive_time: 20,
            max_reconnect_attempts: 3,
            hold_time: 90,
            ..BgpConfig::default()
        };
        let session = BgpSession::from_config(&cfg);
        assert_eq!(session.negotiated_keepalive(), 20);
        assert_eq!(session.max_reconnect_attempts, 3);

        let defaults = BgpSession::default();
        assert_eq!(defaults.max_reconnect_attempts, 10);
        // BgpSession::new starts with hold_time 0 until OPEN is sent.
        assert_eq!(defaults.negotiated_keepalive(), 0);
    }

    #[tokio::test]
    async fn validate_open_negotiates_hold_time() {
        let cfg = BgpConfig {
            hold_time: 90,
            keepalive_time: 0,
            ..BgpConfig::default()
        };
        let mut session = BgpSession::from_config(&cfg);
        let open = crate::messages::BgpOpen {
            version: 4,
            my_asn: cfg.peer_asn,
            hold_time: 30,
            bgp_id: 0x0A00_0002,
            opt_params: Vec::new(),
        };
        session.validate_open(&open).await.unwrap();
        assert_eq!(session.hold_time, 30);
        assert_eq!(session.negotiated_keepalive(), 10);
    }

    #[tokio::test]
    async fn validate_open_zero_hold_time_disables_keepalive() {
        let cfg = BgpConfig {
            hold_time: 90,
            keepalive_time: 0,
            ..BgpConfig::default()
        };
        let mut session = BgpSession::from_config(&cfg);
        let open = crate::messages::BgpOpen {
            version: 4,
            my_asn: cfg.peer_asn,
            hold_time: 0,
            bgp_id: 0x0A00_0002,
            opt_params: Vec::new(),
        };
        session.validate_open(&open).await.unwrap();
        assert_eq!(session.hold_time, 0);
        assert_eq!(session.negotiated_keepalive(), 0);
    }

    #[tokio::test]
    async fn validate_open_remembers_flowspec_capability() {
        let cfg = BgpConfig::default();
        let mut session = BgpSession::from_config(&cfg);
        let open = crate::messages::BgpOpen {
            version: 4,
            my_asn: cfg.peer_asn,
            hold_time: 90,
            bgp_id: 0x0A00_0002,
            opt_params: vec![crate::messages::BgpCapability {
                code: 1,
                length: 4,
                value: [0, 1, 0, 133],
            }],
        };
        session.validate_open(&open).await.unwrap();
        assert!(session.peer_flowspec, "MP-BGP SAFI 133 must be remembered");

        // Without capability, send_update fails before touching the socket.
        let mut no_cap = BgpSession::from_config(&cfg);
        no_cap
            .validate_open(&crate::messages::BgpOpen {
                opt_params: Vec::new(),
                ..open.clone()
            })
            .await
            .unwrap();
        let fs = crate::flowspec::FlowSpecNLRI::rtbh_flowspec("198.51.100.1").unwrap();
        let err = no_cap
            .send_update(fs, crate::attributes::ExtendedCommunity::flowspec_discard())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("SAFI 133"), "error: {err}");
    }

    #[test]
    fn ibgp_requires_explicit_stable_router_id() {
        let cfg = BgpConfig {
            local_asn: 65001,
            peer_asn: 65001,
            router_id: 0,
            ..BgpConfig::default()
        };
        assert!(cfg.validate().is_err());
        assert_eq!(BgpSession::from_config(&cfg).router_id, 0);

        let explicit = BgpConfig {
            router_id: 0x0A00_0001,
            ..cfg
        };
        assert_eq!(BgpSession::from_config(&explicit).router_id, 0x0A00_0001);
    }

    #[tokio::test]
    async fn run_keepalive_stops_when_sender_dropped() {
        let (tx, rx) = tokio::sync::watch::channel(false);
        drop(tx);
        let mut session = BgpSession {
            connected: true,
            ..BgpSession::default()
        };
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            session.run_keepalive(60, rx),
        )
        .await;
        assert!(matches!(result, Ok(Ok(()))), "dropped sender must end loop");
        assert!(!session.is_connected());
    }

    #[tokio::test]
    async fn run_keepalive_stops_on_true() {
        let (tx, rx) = tokio::sync::watch::channel(false);
        tx.send(true).unwrap();
        let mut session = BgpSession::default();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            session.run_keepalive(60, rx),
        )
        .await;
        assert!(matches!(result, Ok(Ok(()))));
        // Chat-audit batch 6: the sibling drop test asserts connectivity;
        // this one must too — a stop must leave the session disconnected.
        assert!(
            !session.is_connected(),
            "run_keepalive stopping must not leave the session connected"
        );
    }

    #[tokio::test]
    async fn write_timeout_aborts_pending_write() {
        // Duplex buffer holds 8 bytes; a larger write can never drain.
        let (mut writer, _reader) = tokio::io::duplex(8);
        let buf = vec![0u8; 4096];
        let result =
            super::write_all_with_timeout(&mut writer, &buf, std::time::Duration::from_millis(50))
                .await;
        assert!(
            matches!(result, Err(crate::BgpError::Session(ref m)) if m == "write timeout"),
            "{result:?}"
        );
    }
}

#[cfg(test)]
mod remediation_tests {
    use super::BgpSession;
    use crate::config::BgpConfig;

    #[test]
    fn explicit_keepalive_is_bounded_by_negotiated_hold_time() {
        let cfg = BgpConfig {
            hold_time: 90,
            keepalive_time: 20,
            ..BgpConfig::default()
        };
        let mut session = BgpSession::from_config(&cfg);
        session.hold_time = 9;
        assert_eq!(session.negotiated_keepalive(), 3);
    }

    #[test]
    fn zero_negotiated_hold_time_disables_override() {
        let cfg = BgpConfig {
            hold_time: 90,
            keepalive_time: 20,
            ..BgpConfig::default()
        };
        let mut session = BgpSession::from_config(&cfg);
        session.hold_time = 0;
        assert_eq!(session.negotiated_keepalive(), 0);
    }

    #[test]
    fn ibgp_without_explicit_router_id_does_not_invent_peer_identity() {
        let cfg = BgpConfig {
            local_asn: 65001,
            peer_asn: 65001,
            router_id: 0,
            ..BgpConfig::default()
        };
        assert_eq!(BgpSession::from_config(&cfg).router_id, 0);
    }
}

/// RS-CUR-02: time left before an absolute deadline (None = unbounded). Each
/// stage of one logical message must subtract from the same deadline instead
/// of receiving a fresh budget.
fn remaining_until(deadline: Option<tokio::time::Instant>) -> Option<Duration> {
    remaining_at(deadline, tokio::time::Instant::now())
}

/// The pure part of `remaining_until`, so the deadline arithmetic is testable
/// without a paused clock.
fn remaining_at(
    deadline: Option<tokio::time::Instant>,
    now: tokio::time::Instant,
) -> Option<Duration> {
    deadline.map(|d| d.saturating_duration_since(now))
}

#[cfg(test)]
mod read_timeout_tests {
    use super::*;

    /// RS-AUD-019: an unbounded read (hold time zero) completes normally and
    /// a bounded read still times out — the disabled-hold path must neither
    /// hang forever nor invent a 90 s timeout.
    /// RS-CUR-02: every stage of one PDU shares one deadline, so stage 2 gets
    /// only the time stage 1 left. A fresh per-stage budget multiplied the
    /// message deadline by the number of stages (3x with HMAC).
    #[test]
    fn remaining_at_shrinks_across_stages() {
        let start = tokio::time::Instant::now();
        let deadline = Some(start + Duration::from_secs(10));
        assert_eq!(remaining_at(deadline, start), Some(Duration::from_secs(10)));
        // Stage 2 starts 6s later and must see the SAME deadline.
        assert_eq!(
            remaining_at(deadline, start + Duration::from_secs(6)),
            Some(Duration::from_secs(4)),
            "second stage must inherit the deadline, not get a fresh 10s"
        );
        // Past the deadline: zero, never a fresh budget.
        assert_eq!(
            remaining_at(deadline, start + Duration::from_secs(99)),
            Some(Duration::ZERO)
        );
        assert_eq!(
            remaining_at(None, start),
            None,
            "zero hold time stays unbounded"
        );
    }

    /// F-027 (review): a malformed header must NOT poison the persistent
    /// rx_buf — the next read must parse a fresh valid frame instead of
    /// re-verifying the same bad bytes forever.
    /// Mutation: keep the bad 19 bytes on verify error and the second read
    /// errors again (or blocks on a buffer that never clears).
    #[tokio::test]
    async fn malformed_header_does_not_poison_rx_buf() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut peer = TcpStream::connect(addr).await.unwrap();
        let (server_side, _) = listener.accept().await.unwrap();
        let mut session = BgpSession::new(65000, 65001, "127.0.0.1".parse().unwrap(), addr.port());
        session.stream = Some(server_side);

        // 19 garbage bytes: bad marker => BgpHeader::verify fails.
        peer.write_all(&[0x00u8; 19]).await.unwrap();
        let first = tokio::time::timeout(Duration::from_secs(1), session.read_message())
            .await
            .expect("must not hang");
        assert!(first.is_err(), "malformed header must be rejected");

        // A fresh valid KEEPALIVE after the failure must parse cleanly.
        let mut pdu = vec![0xFFu8; 16];
        pdu.extend_from_slice(&19u16.to_be_bytes());
        pdu.push(4);
        peer.write_all(&pdu).await.unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(1), session.read_message())
            .await
            .expect("resumed read must not hang")
            .expect("fresh frame parses after a rejected header");
        assert!(matches!(msg, crate::messages::BgpMessage::Keepalive));
    }

    /// F-027: the session loop's `select!` cancels `read_message()` whenever
    /// the keepalive ticker or shutdown wins. Bytes consumed before the
    /// cancellation must survive — `read_exact` discarded them, so the next
    /// read started at the wrong offset and the session desynced.
    /// Mutation: read into a local buffer again and the second read errors.
    #[tokio::test]
    async fn partial_pdu_survives_cancelled_read() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut peer = TcpStream::connect(addr).await.unwrap();
        let (server_side, _) = listener.accept().await.unwrap();
        let mut session = BgpSession::new(65000, 65001, "127.0.0.1".parse().unwrap(), addr.port());
        session.stream = Some(server_side);

        // KEEPALIVE: 16 x 0xFF, length 19, type 4.
        let mut pdu = vec![0xFFu8; 16];
        pdu.extend_from_slice(&19u16.to_be_bytes());
        pdu.push(4);
        // Half a header, then cancel the read by timing it out.
        peer.write_all(&pdu[..10]).await.unwrap();
        let cancelled =
            tokio::time::timeout(Duration::from_millis(30), session.read_message()).await;
        assert!(cancelled.is_err(), "read must still be pending mid-header");

        // Remaining header bytes arrive AFTER the cancellation; the resume
        // must complete the same PDU instead of desyncing.
        peer.write_all(&pdu[10..]).await.unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(1), session.read_message())
            .await
            .expect("resumed read must not hang or desync")
            .expect("complete KEEPALIVE parses");
        assert!(matches!(msg, crate::messages::BgpMessage::Keepalive));
    }
}
