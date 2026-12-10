use frame_support::{pallet_prelude::*, traits::Currency};

pub use acurast_p2p_proto::EndpointId;

pub type BalanceOf<T> =
	<<T as crate::Config>::Currency as Currency<<T as frame_system::Config>::AccountId>>::Balance;

/// Maximum length of a relay URL in bytes.
pub const MAX_RELAY_URL_LEN: u32 = acurast_p2p_proto::MAX_RELAY_URL_LEN as u32;

/// Hashed with the runtime's hasher, the topic of the events that remove endpoints in
/// `System::EventTopics`.
pub const REMOVAL_TOPIC: &[u8] = b"acurast:p2p:endpoint-removal";

/// Relay URL, `https://host[:port]`, ASCII.
pub type RelayUrl = BoundedVec<u8, ConstU32<MAX_RELAY_URL_LEN>>;

/// A relay node of the P2P layer, keyed on chain by its [`EndpointId`].
#[derive(
	Debug, Encode, Decode, DecodeWithMemTracking, MaxEncodedLen, TypeInfo, Clone, PartialEq, Eq,
)]
pub struct RelayNode<AccountId> {
	pub url: RelayUrl,
	/// UDP port for QUIC address discovery; `None` disables it for this relay.
	pub quic_port: Option<u16>,
	/// ISO 3166-1 numeric country code.
	pub country: u16,
	/// Contact of the operator; it has no on-chain powers over the entry.
	pub operator: AccountId,
}

/// A change to the relay nodes, see `update_relay_nodes`.
#[derive(
	Debug, Encode, Decode, DecodeWithMemTracking, MaxEncodedLen, TypeInfo, Clone, PartialEq, Eq,
)]
pub enum RelayNodeUpdate<AccountId> {
	/// Adds the relay node `id`, or replaces it if it already exists.
	Set { id: EndpointId, node: RelayNode<AccountId> },
	/// Removes the relay node `id`.
	Remove { id: EndpointId },
}

/// Roles of an endpoint in the P2P layer, as a set of flags. Computed from chain state by
/// `Pallet::roles`.
#[derive(
	Debug,
	Default,
	Encode,
	Decode,
	DecodeWithMemTracking,
	MaxEncodedLen,
	TypeInfo,
	Clone,
	Copy,
	PartialEq,
	Eq,
)]
pub struct Roles(pub u8);

impl Roles {
	/// The endpoint is registered by an account.
	pub const REGISTERED: Self = Self(acurast_p2p_proto::ROLE_REGISTERED);
	/// The endpoint is registered by an attested processor.
	pub const PROCESSOR: Self = Self(acurast_p2p_proto::ROLE_PROCESSOR);
	/// The endpoint is registered by a manager.
	pub const MANAGER: Self = Self(acurast_p2p_proto::ROLE_MANAGER);
	/// The endpoint is a relay node.
	pub const RELAY: Self = Self(acurast_p2p_proto::ROLE_RELAY);

	pub const fn empty() -> Self {
		Self(0)
	}

	/// Whether all roles of `other` are in `self`.
	pub const fn contains(self, other: Self) -> bool {
		self.0 & other.0 == other.0
	}

	/// Whether `self` and `other` have at least one role in common.
	pub const fn intersects(self, other: Self) -> bool {
		self.0 & other.0 != 0
	}
}

impl core::ops::BitOr for Roles {
	type Output = Self;

	fn bitor(self, other: Self) -> Self {
		Self(self.0 | other.0)
	}
}

impl core::ops::BitOrAssign for Roles {
	fn bitor_assign(&mut self, other: Self) {
		self.0 |= other.0;
	}
}
