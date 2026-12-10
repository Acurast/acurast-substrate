//! Runtime API of the P2P layer. Nodes call it in-process; processors and other clients call
//! it over RPC (`state_call`).

// `decl_runtime_apis!` repeats the bounds of the generic parameters in the code it generates.
#![allow(clippy::multiple_bound_locations)]

use parity_scale_codec::Codec;
use sp_std::vec::Vec;

use crate::{EndpointId, RelayNode, Roles};

sp_api::decl_runtime_apis! {
	pub trait P2pApi<AccountId: Codec> {
		/// Roles of the endpoint `id`.
		fn roles(id: EndpointId) -> Roles;
		/// Account that registered the endpoint `id`.
		fn endpoint_owner(id: EndpointId) -> Option<AccountId>;
		/// Endpoints registered by `account`.
		fn endpoints(account: AccountId) -> Vec<EndpointId>;
		/// All relay nodes.
		fn relay_nodes() -> Vec<(EndpointId, RelayNode<AccountId>)>;
		/// Endpoints of the processors that jobs were assigned to in this block, each with the
		/// SCALE-encoded ids of those jobs, for the relay nodes to notify them.
		fn assignment_notices() -> Vec<(EndpointId, Vec<Vec<u8>>)>;
		/// Endpoints the events of this block removed, or may have: their registration ended, or
		/// their relay entry was set or removed. The relay nodes disconnect those no longer known.
		fn removed_endpoints() -> Vec<EndpointId>;
	}
}
