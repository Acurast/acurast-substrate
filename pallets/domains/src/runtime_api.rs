//! Runtime API of the domains pallet, called in-process by the nodes running a tunnel relay.

// `decl_runtime_apis!` repeats the bounds of the generic parameters in the code it generates.
#![allow(clippy::multiple_bound_locations)]

use parity_scale_codec::Codec;
use sp_std::vec::Vec;

use crate::Revocation;

sp_api::decl_runtime_apis! {
	pub trait DomainsApi<AccountId: Codec> {
		/// The revocations among the events of this block. The runtime decodes its own events, so
		/// the node needs none of their types.
		fn revocations() -> Vec<Revocation<AccountId>>;
	}
}
