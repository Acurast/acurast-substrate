//! The P2P relay node, with access control and removals read from the chain.

use std::sync::Arc;

use acurast_runtime_common::{opaque::Block, types::Hash};
use sp_api::ConstructRuntimeApi;

use sc_service::{Configuration, TaskManager};
use substrate_prometheus_endpoint::Registry;

use super::events::{block_items, finalized_blocks};
use super::{runtime_call, storage_key, ParachainClient};
use crate::client::RuntimeApiCollection;

/// P2P chain state read from the node's client.
///
/// Calls the P2P runtime API by name, so the node also runs with runtimes that have no P2P pallet:
/// there every call fails and the relay refuses endpoints that are not allowlisted.
struct ClientChainView<RuntimeApi> {
	client: Arc<ParachainClient<RuntimeApi>>,
	sync_oracle: Arc<dyn sp_consensus::SyncOracle + Send + Sync>,
}

impl<RuntimeApi> acurast_p2p_relay::ChainView for ClientChainView<RuntimeApi>
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	type Hash = Hash;

	/// The finalized block, not the best one: access is checked against the same state as the
	/// removals in `removed_endpoints`.
	fn best_hash(&self) -> Hash {
		use sp_blockchain::HeaderBackend;
		self.client.info().finalized_hash
	}

	/// Read from storage, without a runtime call: anyone can connect with a fresh key.
	///
	/// Fails while the node is major-syncing, which refuses every endpoint not explicitly allowed
	/// and disconnects none: the finalized state is old, and removals in the blocks the node
	/// catches up on may be missed. The relay caches roles per finalized block, so endpoints
	/// already cached at the current one are still admitted.
	fn is_known(&self, at: Hash, id: &acurast_p2p_relay::EndpointId) -> Result<bool, String> {
		use sc_client_api::StorageProvider;
		if self.sync_oracle.is_major_syncing() {
			return Err("node is syncing".into());
		}
		for map in P2P_ENDPOINT_MAPS {
			let key = storage_key(b"AcurastP2p", map, &[id]);
			if self.client.storage(at, &key).map_err(|e| e.to_string())?.is_some() {
				return Ok(true);
			}
		}
		Ok(false)
	}

	fn roles(&self, at: Hash, id: &acurast_p2p_relay::EndpointId) -> Result<u8, String> {
		self.call::<pallet_acurast_p2p::Roles>(at, "P2pApi_roles", id)
			.map(|roles| roles.0)
	}

	fn relay_nodes(&self, at: Hash) -> Result<Vec<acurast_p2p_relay::RelayNodeInfo>, String> {
		let nodes: Vec<(
			pallet_acurast_p2p::EndpointId,
			pallet_acurast_p2p::RelayNode<acurast_runtime_common::types::AccountId>,
		)> = self.call(at, "P2pApi_relay_nodes", &())?;
		Ok(nodes
			.into_iter()
			.map(|(id, node)| acurast_p2p_relay::RelayNodeInfo { id, url: node.url.into_inner() })
			.collect())
	}

	fn block_number(&self, at: Hash) -> Result<u32, String> {
		use sp_blockchain::HeaderBackend;
		self.client
			.number(at)
			.map_err(|e| e.to_string())?
			.ok_or_else(|| format!("unknown block {at}"))
	}

	fn assignment_notices(&self, at: Hash) -> Result<acurast_p2p_relay::AssignmentNotices, String> {
		self.call(at, "P2pApi_assignment_notices", &())
	}

	fn endpoint_owner(
		&self,
		at: Hash,
		id: &acurast_p2p_relay::EndpointId,
	) -> Result<Option<String>, String> {
		let owner: Option<acurast_runtime_common::types::AccountId> =
			self.call(at, "P2pApi_endpoint_owner", id)?;
		Ok(owner.map(|account| account.to_string()))
	}
}

impl<RuntimeApi> ClientChainView<RuntimeApi>
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	fn call<R: parity_scale_codec::Decode>(
		&self,
		at: Hash,
		method: &str,
		args: &impl parity_scale_codec::Encode,
	) -> Result<R, String> {
		runtime_call(&self.client, at, method, args)
	}
}

/// Storage maps of the P2P pallet keyed by endpoint id with `Blake2_128Concat`: an endpoint is
/// known while it has an entry in one of them.
const P2P_ENDPOINT_MAPS: [&[u8]; 2] = [b"EndpointOwner", b"RelayNodes"];

/// Assignment notices are sent for at most this many blocks of one finality notification, the
/// latest ones: the minimum time between a match and the start of its execution (5 minutes) in
/// blocks. Notices for older blocks would come too late.
const MAX_NOTICE_BLOCKS: usize = 50;

/// Starts the relay node: the relay, with access control backed by the chain state of
/// `client`, and the node's endpoint. The metrics of the processors' network reports go to
/// `prometheus_registry`.
pub(super) fn start<RuntimeApi>(
	setup: acurast_p2p_relay::RelaySetup,
	node_secret: [u8; 32],
	client: Arc<ParachainClient<RuntimeApi>>,
	sync_oracle: Arc<dyn sp_consensus::SyncOracle + Send + Sync>,
	task_manager: &TaskManager,
	prometheus_registry: Option<&Registry>,
) where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	use futures::StreamExt;
	use sc_client_api::BlockchainEvents;

	let best_blocks = client
		.import_notification_stream()
		.filter_map(|n| futures::future::ready(n.is_new_best.then_some(n.hash)));
	// Finality may skip blocks: those are in the tree route, of which only the latest count.
	let finalized = client.finality_notification_stream().flat_map(|n| {
		let blocks: Vec<_> = finalized_blocks(&n).collect();
		let skipped = blocks.len().saturating_sub(MAX_NOTICE_BLOCKS);
		if skipped > 0 {
			log::debug!(target: "p2p-assignments", "No notices for {skipped} older finalized blocks");
		}
		futures::stream::iter(blocks.into_iter().skip(skipped))
	});
	// Endpoints that finalized blocks removed, or may have: the relay checks each at the latest
	// block of the notification.
	let removed_endpoints = {
		let client = client.clone();
		let sync_oracle = sync_oracle.clone();
		client
			.finality_notification_stream()
			.then(move |n| {
				let client = client.clone();
				let syncing = sync_oracle.is_major_syncing();
				// Blocking: a notification after a long finality gap reads the removals of every
				// block in it, which would stall the relay's task.
				tokio::task::spawn_blocking(move || {
					let ids: Vec<acurast_p2p_relay::EndpointId> = finalized_blocks(&n)
						.flat_map(|at| {
							block_items::<
								dyn pallet_acurast_p2p::runtime_api::P2pApi<
									Block,
									acurast_runtime_common::types::AccountId,
								>,
								_,
								_,
							>(
								client.as_ref(),
								at,
								pallet_acurast_p2p::REMOVAL_TOPIC,
								"P2pApi_removed_endpoints",
								"p2p-relay",
							)
						})
						.collect();
					(syncing, n.hash, ids)
				})
			})
			.scan(Vec::new(), |held, joined| {
				futures::future::ready(Some(
					joined.ok().and_then(|(syncing, hash, ids)| release(held, syncing, hash, ids)),
				))
			})
			.filter_map(futures::future::ready)
			.boxed()
	};
	let chain = Arc::new(ClientChainView { client, sync_oracle });
	let tasks = acurast_p2p_relay::tasks(
		setup,
		node_secret,
		chain,
		best_blocks,
		finalized,
		removed_endpoints,
		prometheus_registry,
	);

	let spawn = task_manager.spawn_handle();
	spawn.spawn("p2p-relay", None, tasks.relay);
	spawn.spawn("p2p-endpoint", None, tasks.endpoint);
	if let Some(listing) = tasks.listing {
		spawn.spawn("p2p-relay-listing", None, listing);
	}
}

/// Adds `ids`, removed by the blocks up to `hash`, to the `held` ones and gives all of them for
/// the relay to check at `hash`, unless the node is `syncing`: then `is_known` fails and the relay
/// would disconnect none, so they are held until the sync ends.
fn release(
	held: &mut Vec<acurast_p2p_relay::EndpointId>,
	syncing: bool,
	hash: Hash,
	ids: Vec<acurast_p2p_relay::EndpointId>,
) -> Option<(Hash, Vec<acurast_p2p_relay::EndpointId>)> {
	held.extend(ids);
	if syncing {
		return None;
	}
	let mut ids = std::mem::take(held);
	ids.sort_unstable();
	ids.dedup();
	(!ids.is_empty()).then_some((hash, ids))
}

/// The node's Ed25519 network key, which is also the identity of its P2P endpoint.
pub(super) fn node_secret(config: &Configuration) -> sc_service::error::Result<[u8; 32]> {
	let keypair = config.network.node_key.clone().into_keypair()?;
	let secret = keypair.secret();
	secret
		.as_ref()
		.try_into()
		.map_err(|_| sc_service::Error::Other("node key is not 32 bytes".into()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn removals_are_held_while_syncing() {
		let (a, b) = (Hash::repeat_byte(1), Hash::repeat_byte(2));
		let mut held = Vec::new();
		assert_eq!(release(&mut held, false, a, vec![]), None);
		assert_eq!(release(&mut held, true, a, vec![[3; 32], [1; 32]]), None);
		assert_eq!(release(&mut held, true, a, vec![]), None);
		assert_eq!(
			release(&mut held, false, b, vec![[1; 32], [2; 32]]),
			Some((b, vec![[1; 32], [2; 32], [3; 32]]))
		);
		assert!(held.is_empty());
		assert_eq!(release(&mut held, false, b, vec![[4; 32]]), Some((b, vec![[4; 32]])));
	}

	/// A wrong key would make the relay refuse every endpoint.
	#[test]
	fn p2p_endpoint_keys_match_the_pallet() {
		let id = [7; 32];
		assert_eq!(
			storage_key(b"AcurastP2p", b"EndpointOwner", &[&id]).0,
			pallet_acurast_p2p::EndpointOwner::<acurast_kusama_runtime::Runtime>::hashed_key_for(
				id
			)
		);
		assert_eq!(
			storage_key(b"AcurastP2p", b"RelayNodes", &[&id]).0,
			pallet_acurast_p2p::RelayNodes::<acurast_kusama_runtime::Runtime>::hashed_key_for(id)
		);
		assert_eq!(
			storage_key(b"AcurastP2p", b"EndpointOwner", &[&id]).0,
			pallet_acurast_p2p::EndpointOwner::<acurast_rococo_runtime::Runtime>::hashed_key_for(
				id
			)
		);
	}
}
