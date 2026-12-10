//! What finalized blocks revoke, read for the tunnel and the P2P relay.

use acurast_runtime_common::{opaque::Block, types::Hash};
use sc_client_api::{FinalityNotification, StorageProvider};
use sp_api::{ApiExt, ConstructRuntimeApi, ProvideRuntimeApi, RuntimeApiInfo};

use super::{runtime_call, storage_key, ParachainClient};
use crate::client::RuntimeApiCollection;

/// The blocks a finality notification finalizes, oldest first: `tree_route` holds those
/// finalized implicitly.
pub(super) fn finalized_blocks(
	notification: &FinalityNotification<Block>,
) -> impl Iterator<Item = Hash> + '_ {
	notification.tree_route.iter().copied().chain([notification.hash])
}

/// The `System::EventTopics` key of the topic the pallets hash from `seed`. The Acurast runtimes
/// hash with Blake2-256.
pub(super) fn event_topic_key(seed: &[u8]) -> sp_storage::StorageKey {
	storage_key(b"System", b"EventTopics", &[&sp_io::hashing::blake2_256(seed)])
}

/// What the runtime API function `method` of `Api` returns at block `at`, read off the block's
/// events by the runtime itself, so the node needs none of the event types. Called only if the
/// block has events under the topic of `topic_seed`, which skips the many blocks without any. A
/// runtime without `Api` gives none. A failed read, e.g. state pruned after a long finality gap,
/// is logged under `target` and gives none.
pub(super) fn block_items<Api, RuntimeApi, R>(
	client: &ParachainClient<RuntimeApi>,
	at: Hash,
	topic_seed: &[u8],
	method: &str,
	target: &str,
) -> Vec<R>
where
	Api: RuntimeApiInfo + ?Sized,
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
	R: parity_scale_codec::Decode,
{
	match client.storage(at, &event_topic_key(topic_seed)) {
		Ok(Some(_)) => {},
		Ok(None) => return Vec::new(),
		Err(e) => {
			log::warn!(target: target, "Cannot read what block {at} revokes: {e}");
			return Vec::new();
		},
	}
	let items = match client.runtime_api().has_api::<Api>(at) {
		Ok(true) => runtime_call(client, at, method, &()),
		Ok(false) => {
			log::debug!(target: target, "No {method} in the runtime of block {at}");
			return Vec::new();
		},
		Err(e) => Err(e.to_string()),
	};
	items.unwrap_or_else(|e| {
		log::warn!(target: target, "Cannot read what block {at} revokes: {e}");
		Vec::new()
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A wrong key would make the nodes skip every revocation and removal.
	#[test]
	fn event_topic_keys_match_the_runtime() {
		use acurast_kusama_runtime::{Runtime, RuntimeEvent};

		sp_io::TestExternalities::default().execute_with(|| {
			frame_system::Pallet::<Runtime>::set_block_number(1);
			frame_system::Pallet::<Runtime>::deposit_event_indexed(
				&[
					pallet_acurast_domains::Pallet::<Runtime>::revocation_topic(),
					pallet_acurast_p2p::Pallet::<Runtime>::removal_topic(),
				],
				RuntimeEvent::System(frame_system::Event::CodeUpdated { hash: Default::default() }),
			);
			for seed in
				[pallet_acurast_domains::REVOCATION_TOPIC, pallet_acurast_p2p::REMOVAL_TOPIC]
			{
				assert!(sp_io::storage::get(&event_topic_key(seed).0).is_some());
			}
			assert!(sp_io::storage::get(&event_topic_key(b"other").0).is_none());
		});
	}
}
