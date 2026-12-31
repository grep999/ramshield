//! Signed domain-intelligence feed format, independent of DNS and enforcement.
//! Domains are ASCII DNS A-labels; callers must IDNA-convert Unicode names.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use thiserror::Error;

const MAGIC: &[u8; 4] = b"RSDI";
const VERSION: u16 = 1;
const SIG_LEN: usize = 64;
const HEADER_LEN: usize = 36;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainEntry {
    pub domain: String,
    pub category: String,
    pub confidence: u8,
    /// Unix timestamp; zero inherits the feed expiry.
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    pub generation: u64,
    pub created_at: u64,
    pub expires_at: u64,
    pub entries: Vec<DomainEntry>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FeedError {
    #[error("invalid feed header")]
    Header,
    #[error("unsupported feed version {0}")]
    Version(u16),
    #[error("feed exceeds size or entry limit")]
    Limit,
    #[error("invalid domain: {0}")]
    Domain(String),
    #[error("invalid category: {0}")]
    Category(String),
    #[error("duplicate domains or non-canonical ordering")]
    Ordering,
    #[error("invalid feed or entry lifetime")]
    InvalidLifetime,
    #[error("feed has expired or is not yet valid")]
    Expired,
    #[error("feed generation rollback")]
    Rollback,
    #[error("truncated or malformed feed")]
    Truncated,
    #[error("signature verification failed")]
    Signature,
}

impl Feed {
    pub fn canonical_domain(input: &str) -> Result<String, FeedError> {
        let domain = input
            .strip_suffix('.')
            .unwrap_or(input)
            .to_ascii_lowercase();
        if domain.is_empty() || domain.len() > 253 || !domain.is_ascii() {
            return Err(FeedError::Domain(input.to_owned()));
        }
        for label in domain.split('.') {
            if label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Err(FeedError::Domain(input.to_owned()));
            }
        }
        Ok(domain)
    }

    fn validate(&mut self) -> Result<(), FeedError> {
        if self.expires_at <= self.created_at {
            return Err(FeedError::InvalidLifetime);
        }
        if self.entries.len() > MAX_ENTRIES {
            return Err(FeedError::Limit);
        }
        for e in &mut self.entries {
            e.domain = Self::canonical_domain(&e.domain)?;
            if e.category.is_empty()
                || e.category.len() > 32
                || !e
                    .category
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
            {
                return Err(FeedError::Category(e.category.clone()));
            }
            if e.expires_at != 0
                && (e.expires_at <= self.created_at || e.expires_at > self.expires_at)
            {
                return Err(FeedError::InvalidLifetime);
            }
        }
        self.entries.sort_by(|a, b| a.domain.cmp(&b.domain));
        if self.entries.windows(2).any(|w| w[0].domain == w[1].domain) {
            return Err(FeedError::Ordering);
        }
        Ok(())
    }

    /// Wire: RSDI, version:u16, reserved:u16, generation/created/expiry:u64,
    /// count:u32, length-prefixed records, then Ed25519 signature[64].
    pub fn sign(mut self, key: &SigningKey) -> Result<Vec<u8>, FeedError> {
        self.validate()?;
        let mut out = Vec::with_capacity(HEADER_LEN + self.entries.len() * 40 + SIG_LEN);
        out.extend_from_slice(MAGIC);
        put16(&mut out, VERSION);
        put16(&mut out, 0);
        put64(&mut out, self.generation);
        put64(&mut out, self.created_at);
        put64(&mut out, self.expires_at);
        put32(&mut out, self.entries.len() as u32);
        for e in self.entries {
            put16(&mut out, e.domain.len() as u16);
            out.extend_from_slice(e.domain.as_bytes());
            out.push(e.category.len() as u8);
            out.extend_from_slice(e.category.as_bytes());
            out.push(e.confidence);
            put64(&mut out, e.expires_at);
            if out.len() > MAX_BYTES - SIG_LEN {
                return Err(FeedError::Limit);
            }
        }
        let sig = key.sign(&out);
        out.extend_from_slice(&sig.to_bytes());
        Ok(out)
    }

    /// Verify signature before parsing. minimum_generation must be loaded
    /// from durable consumer state to prevent replay of older signed feeds.
    pub fn verify(
        bytes: &[u8],
        key: &VerifyingKey,
        now: u64,
        minimum_generation: u64,
    ) -> Result<Self, FeedError> {
        if bytes.len() < HEADER_LEN + SIG_LEN || bytes.len() > MAX_BYTES {
            return Err(FeedError::Limit);
        }
        let signed_len = bytes.len() - SIG_LEN;
        let sig = Signature::from_slice(&bytes[signed_len..]).map_err(|_| FeedError::Signature)?;
        key.verify(&bytes[..signed_len], &sig)
            .map_err(|_| FeedError::Signature)?;

        let mut c = Cursor {
            bytes: &bytes[..signed_len],
            pos: 0,
        };
        if c.take(4)? != MAGIC {
            return Err(FeedError::Header);
        }
        let version = c.u16()?;
        if version != VERSION { return Err(FeedError::Version(version)); }
        if c.u16()? != 0 { return Err(FeedError::Header); }
        let generation = c.u64()?;
        let created_at = c.u64()?;
        let expires_at = c.u64()?;
        let count = c.u32()? as usize;
        if count > MAX_ENTRIES {
            return Err(FeedError::Limit);
        }
        if generation < minimum_generation {
            return Err(FeedError::Rollback);
        }
        if expires_at <= created_at {
            return Err(FeedError::InvalidLifetime);
        }
        if now < created_at || now >= expires_at {
            return Err(FeedError::Expired);
        }

        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let n = c.u16()? as usize;
            if n == 0 || n > 253 {
                return Err(FeedError::Limit);
            }
            let domain = std::str::from_utf8(c.take(n)?)
                .map_err(|_| FeedError::Truncated)?
                .to_owned();
            let n = c.u8()? as usize;
            if n == 0 || n > 32 {
                return Err(FeedError::Limit);
            }
            let category = std::str::from_utf8(c.take(n)?)
                .map_err(|_| FeedError::Truncated)?
                .to_owned();
            let confidence = c.u8()?;
            let expires_at = c.u64()?;
            entries.push(DomainEntry {
                domain,
                category,
                confidence,
                expires_at,
            });
        }
        if !c.empty() { return Err(FeedError::Truncated); }
        let mut feed = Feed { generation, created_at, expires_at, entries };
        let original = feed.entries.clone();
        feed.validate()?;
        if feed.entries != original { return Err(FeedError::Ordering); }
        feed.entries.retain(|e| e.expires_at == 0 || now < e.expires_at);
        Ok(feed)
    }

    /// Exact or parent-domain match, respecting DNS label boundaries.
    pub fn contains_domain(&self, query: &str) -> Result<Option<&DomainEntry>, FeedError> {
        let query = Self::canonical_domain(query)?;
        let mut candidate = query.as_str();
        loop {
            if let Ok(i) = self
                .entries
                .binary_search_by(|e| e.domain.as_str().cmp(candidate))
            {
                return Ok(Some(&self.entries[i]));
            }
            match candidate.find('.') {
                Some(i) => candidate = &candidate[i + 1..],
                None => return Ok(None),
            }
        }
    }
}

fn put16(v: &mut Vec<u8>, n: u16) {
    v.extend_from_slice(&n.to_le_bytes());
}
fn put32(v: &mut Vec<u8>, n: u32) {
    v.extend_from_slice(&n.to_le_bytes());
}
fn put64(v: &mut Vec<u8>, n: u64) {
    v.extend_from_slice(&n.to_le_bytes());
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], FeedError> {
        let end = self.pos.checked_add(n).ok_or(FeedError::Truncated)?;
        let value = self.bytes.get(self.pos..end).ok_or(FeedError::Truncated)?;
        self.pos = end;
        Ok(value)
    }
    fn u8(&mut self) -> Result<u8, FeedError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, FeedError> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().map_err(|_| FeedError::Truncated)?,
        ))
    }
    fn u32(&mut self) -> Result<u32, FeedError> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| FeedError::Truncated)?,
        ))
    }
    fn u64(&mut self) -> Result<u64, FeedError> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().map_err(|_| FeedError::Truncated)?,
        ))
    }
    fn empty(&self) -> bool {
        self.pos == self.bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }
    fn feed() -> Feed {
        Feed {
            generation: 4,
            created_at: 100,
            expires_at: 500,
            entries: vec![
                DomainEntry {
                    domain: "BAD.Example.com.".into(),
                    category: "malware".into(),
                    confidence: 99,
                    expires_at: 400,
                },
                DomainEntry {
                    domain: "phish.test".into(),
                    category: "phishing".into(),
                    confidence: 90,
                    expires_at: 0,
                },
            ],
        }
    }

    #[test]
    fn signed_roundtrip_sorts_and_normalizes() {
        let k = key();
        let bytes = feed().sign(&k).unwrap();
        let got = Feed::verify(&bytes, &k.verifying_key(), 200, 4).unwrap();
        assert_eq!(got.entries[0].domain, "bad.example.com");
        assert_eq!(got.entries.len(), 2);
    }
    #[test]
    fn tampering_fails_signature() {
        let k = key();
        let mut bytes = feed().sign(&k).unwrap();
        let i = bytes.len() - SIG_LEN - 1;
        bytes[i] ^= 1;
        assert_eq!(
            Feed::verify(&bytes, &k.verifying_key(), 200, 0),
            Err(FeedError::Signature)
        );
    }
    #[test]
    fn expiry_and_rollback_are_enforced() {
        let k = key();
        let bytes = feed().sign(&k).unwrap();
        assert_eq!(
            Feed::verify(&bytes, &k.verifying_key(), 500, 0),
            Err(FeedError::Expired)
        );
        assert_eq!(
            Feed::verify(&bytes, &k.verifying_key(), 200, 5),
            Err(FeedError::Rollback)
        );
        assert_eq!(
            Feed::verify(&bytes, &k.verifying_key(), 450, 0)
                .unwrap()
                .entries
                .len(),
            1
        );
    }
    #[test]
    fn suffix_match_has_label_boundary() {
        let k = key();
        let got = Feed::verify(&feed().sign(&k).unwrap(), &k.verifying_key(), 200, 0).unwrap();
        assert!(
            got.contains_domain("ads.bad.example.com")
                .unwrap()
                .is_some()
        );
        assert!(got.contains_domain("notbad.example.com").unwrap().is_none());
    }
    #[test]
    fn invalid_and_duplicate_domains_are_rejected() {
        assert!(Feed::canonical_domain("-bad.example").is_err());
        assert!(Feed::canonical_domain("bad..example").is_err());
        assert!(Feed::canonical_domain("täst.example").is_err());
        let k = key();
        let mut f = feed();
        f.entries.push(f.entries[0].clone());
        assert_eq!(f.sign(&k), Err(FeedError::Ordering));
    }
}
