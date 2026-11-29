/// RamShield discovery module — placeholder.
/// This crate is tracked in the workspace membership but currently provides
/// no public API. It exists to support future mesh/peer discovery features.
pub mod sealed {
    pub trait DiscoveryNode: Send + Sync + 'static {}
}
