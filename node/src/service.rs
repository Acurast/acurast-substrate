//! Service and ServiceFactory implementation. Specialized wrapper over substrate service.

// std
use std::{sync::Arc, time::Duration};

use cumulus_client_cli::CollatorOptions;
// Cumulus Imports
use cumulus_client_collator::service::CollatorService;
use cumulus_client_consensus_aura::collators::lookahead::{self as aura, Params as AuraParams};
use cumulus_client_consensus_common::ParachainBlockImport as TParachainBlockImport;
use cumulus_client_service::{
	build_network, build_relay_chain_interface, prepare_node_config, start_relay_chain_tasks,
	BuildNetworkParams, CollatorSybilResistance, DARecoveryProfile, ParachainHostFunctions,
	ParachainTracingExecuteBlock, StartRelayChainTasksParams,
};
use cumulus_primitives_core::{
	relay_chain::{CollatorPair, ValidationCode},
	ParaId,
};
use cumulus_relay_chain_interface::{OverseerHandle, RelayChainInterface};
// Substrate Imports
use frame_benchmarking_cli::SUBSTRATE_REFERENCE_HARDWARE;
use sc_chain_spec::ChainSpec;
use sc_client_api::Backend;
use sc_consensus::ImportQueue;
use sc_executor::{HeapAllocStrategy, WasmExecutor, DEFAULT_HEAP_ALLOC_STRATEGY};
use sc_network::{NetworkBackend, NetworkBlock, PeerId};
use sc_service::{Configuration, PartialComponents, TFullBackend, TFullClient, TaskManager};
use sc_telemetry::{Telemetry, TelemetryHandle, TelemetryWorker, TelemetryWorkerHandle};
use sc_transaction_pool_api::OffchainTransactionPoolFactory;
use sp_api::ConstructRuntimeApi;
use sp_keystore::KeystorePtr;
use substrate_prometheus_endpoint::Registry;

use crate::client::RuntimeApiCollection;
use acurast_runtime_common::{opaque::Block, types::Hash};

/// The exhaustive enum of Acurast networks.
#[derive(Clone)]
pub enum NetworkVariant {
	#[cfg(any(feature = "acurast-local", feature = "acurast-dev", feature = "acurast-rococo"))]
	Testnet,
	#[cfg(feature = "acurast-kusama")]
	Canary,
	#[cfg(feature = "acurast-mainnet")]
	Mainnet,
}

/// Can be called for a `Configuration` to check if it is a configuration for
/// one of the Acurast networks.
pub trait IdentifyVariant {
	/// Returns the [`NetworkVariant`] of an Acurast network for a configuration.
	fn variant(&self) -> NetworkVariant;
}

impl IdentifyVariant for Box<dyn ChainSpec> {
	fn variant(&self) -> NetworkVariant {
		match self.id() {
			#[cfg(any(
				feature = "acurast-local",
				feature = "acurast-dev",
				feature = "acurast-rococo"
			))]
			id if id.contains("local") || id.contains("dev") || id.contains("rococo") => {
				NetworkVariant::Testnet
			},
			#[cfg(feature = "acurast-kusama")]
			id if id.contains("kusama") => NetworkVariant::Canary,
			#[cfg(feature = "acurast-mainnet")]
			id if id.contains("mainnet") => NetworkVariant::Mainnet,
			_ => panic!("invalid chain spec"),
		}
	}
}

pub type ParachainExecutor = WasmExecutor<ParachainHostFunctions>;
pub type ParachainClient<RuntimeApi> = TFullClient<Block, RuntimeApi, ParachainExecutor>;
pub type ParachainBackend = TFullBackend<Block>;

type ParachainBlockImport<RuntimeApi> =
	TParachainBlockImport<Block, Arc<ParachainClient<RuntimeApi>>, ParachainBackend>;

/// Assembly of PartialComponents (enough to run chain ops subcommands)
pub type Service<RuntimeApi> = PartialComponents<
	ParachainClient<RuntimeApi>,
	ParachainBackend,
	(),
	sc_consensus::DefaultImportQueue<Block>,
	sc_transaction_pool::TransactionPoolHandle<Block, ParachainClient<RuntimeApi>>,
	(ParachainBlockImport<RuntimeApi>, Option<Telemetry>, Option<TelemetryWorkerHandle>),
>;

/// Starts a `ServiceBuilder` for a full service.
///
/// Use this macro if you don't actually need the full service, but just the builder in order to
/// be able to perform chain operations.
pub fn new_partial<RuntimeApi>(
	config: &Configuration,
) -> Result<Service<RuntimeApi>, sc_service::Error>
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	let telemetry = config
		.telemetry_endpoints
		.clone()
		.filter(|x| !x.is_empty())
		.map(|endpoints| -> Result<_, sc_telemetry::Error> {
			let worker = TelemetryWorker::new(16)?;
			let telemetry = worker.handle().new_telemetry(endpoints);
			Ok((worker, telemetry))
		})
		.transpose()?;

	let heap_pages = config
		.executor
		.default_heap_pages
		.map_or(DEFAULT_HEAP_ALLOC_STRATEGY, |h| HeapAllocStrategy::Static { extra_pages: h as _ });

	let executor = ParachainExecutor::builder()
		.with_execution_method(config.executor.wasm_method)
		.with_onchain_heap_alloc_strategy(heap_pages)
		.with_offchain_heap_alloc_strategy(heap_pages)
		.with_max_runtime_instances(config.executor.max_runtime_instances)
		.with_runtime_cache_size(config.executor.runtime_cache_size)
		.build();

	let (client, backend, keystore_container, task_manager) =
		sc_service::new_full_parts_record_import::<Block, RuntimeApi, _>(
			config,
			telemetry.as_ref().map(|(_, telemetry)| telemetry.handle()),
			executor,
			true,
			Default::default(),
		)?;
	let client = Arc::new(client);

	let telemetry_worker_handle = telemetry.as_ref().map(|(worker, _)| worker.handle());

	let telemetry = telemetry.map(|(worker, telemetry)| {
		task_manager.spawn_handle().spawn("telemetry", None, worker.run());
		telemetry
	});

	let transaction_pool = Arc::from(
		sc_transaction_pool::Builder::new(
			task_manager.spawn_essential_handle(),
			client.clone(),
			config.role.is_authority().into(),
		)
		.with_options(config.transaction_pool.clone())
		.with_prometheus(config.prometheus_registry())
		.build(),
	);

	let block_import = ParachainBlockImport::new(client.clone(), backend.clone());

	let import_queue = build_import_queue::<RuntimeApi>(
		client.clone(),
		block_import.clone(),
		config,
		telemetry.as_ref().map(|telemetry| telemetry.handle()),
		&task_manager,
	);

	Ok(PartialComponents {
		backend,
		client,
		import_queue,
		keystore_container,
		task_manager,
		transaction_pool,
		select_chain: (),
		other: (block_import, telemetry, telemetry_worker_handle),
	})
}

/// Normalize a raw EC public-key BIT-STRING (as extracted from the client mTLS
/// cert) to SEC1 compressed form (33 bytes) for P-256.
///
/// Accepts 33-byte SEC1 compressed (`0x02|0x03 || X`) as-is and 65-byte SEC1
/// uncompressed (`0x04 || X || Y`) by selecting prefix `0x02` (Y even) or
/// `0x03` (Y odd). Anything else is returned unchanged so the caller can
/// surface a clear error.
fn compress_p256_pubkey(pubkey: &[u8]) -> Vec<u8> {
	match pubkey.len() {
		33 if matches!(pubkey[0], 0x02 | 0x03) => pubkey.to_vec(),
		65 if pubkey[0] == 0x04 => {
			let mut out = Vec::with_capacity(33);
			let y_odd = pubkey[64] & 1 == 1;
			out.push(if y_odd { 0x03 } else { 0x02 });
			out.extend_from_slice(&pubkey[1..33]);
			out
		},
		_ => pubkey.to_vec(),
	}
}

type AcurastAccountId = sp_core::crypto::AccountId32;
type AcurastJobId = pallet_acurast::JobId<AcurastAccountId>;

/// Build the SCALE storage key for a `StorageDoubleMap` whose two keys both use the
/// `Blake2_128Concat` hasher:
///   twox_128(pallet) ++ twox_128(storage)
///     ++ blake2_128(key1) ++ key1 ++ blake2_128(key2) ++ key2
fn blake2_double_map_storage_key(
	pallet: &[u8],
	storage: &[u8],
	key1_encoded: &[u8],
	key2_encoded: &[u8],
) -> sp_storage::StorageKey {
	let mut key = Vec::with_capacity(16 + 16 + 16 + key1_encoded.len() + 16 + key2_encoded.len());
	key.extend_from_slice(&sp_io::hashing::twox_128(pallet));
	key.extend_from_slice(&sp_io::hashing::twox_128(storage));
	// Blake2_128Concat = blake2_128(data) ++ data
	key.extend_from_slice(&sp_io::hashing::blake2_128(key1_encoded));
	key.extend_from_slice(key1_encoded);
	key.extend_from_slice(&sp_io::hashing::blake2_128(key2_encoded));
	key.extend_from_slice(key2_encoded);
	sp_storage::StorageKey(key)
}

/// Look up the marketplace `Assignment` for a `(processor, job)` pair, i.e. verify the job
/// has been acknowledged/assigned to this processor.
///
/// Reads `AcurastMarketplace::StoredMatches`, a double map keyed by the processor account and
/// the full `JobId`.
fn lookup_assignment<RuntimeApi>(
	client: &ParachainClient<RuntimeApi>,
	at: Hash,
	processor_id: &AcurastAccountId,
	job_id: &AcurastJobId,
) -> anyhow::Result<pallet_acurast_marketplace::Assignment<u128>>
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	use parity_scale_codec::{Decode, Encode};
	use sc_client_api::StorageProvider;

	let key = blake2_double_map_storage_key(
		b"AcurastMarketplace",
		b"StoredMatches",
		&processor_id.encode(),
		&job_id.encode(),
	);
	let data = client
		.storage(at, &key)
		.map_err(|e| anyhow::anyhow!("storage query failed: {:?}", e))?
		.ok_or_else(|| anyhow::anyhow!("no assignment found for processor/job"))?;

	// Decode Assignment<u128> (Balance = u128)
	Decode::decode(&mut &data.0[..])
		.map_err(|e| anyhow::anyhow!("failed to decode assignment: {:?}", e))
}

/// Read the `allow_only_verified_sources` flag of a job's on-chain registration.
///
/// Reads `Acurast::StoredJobRegistration`, a double map that splits the `JobId` into its two
/// components (`MultiOrigin` and `JobIdSequence`) as separate keys. Only the prefix of
/// `JobRegistration` up to and including `allow_only_verified_sources` (the 3rd field) is
/// decoded, avoiding the runtime-specific `extra` field. `BoundedVec` encodes identically to
/// `Vec`, so the prefix layout is: `script: Vec<u8>`,
/// `allowed_sources: Option<Vec<AccountId32>>`, `allow_only_verified_sources: bool`.
fn lookup_job_allow_only_verified_sources<RuntimeApi>(
	client: &ParachainClient<RuntimeApi>,
	at: Hash,
	job_id: &AcurastJobId,
) -> anyhow::Result<bool>
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	use parity_scale_codec::{Decode, Encode};
	use sc_client_api::StorageProvider;

	let key = blake2_double_map_storage_key(
		b"Acurast",
		b"StoredJobRegistration",
		&job_id.0.encode(),
		&job_id.1.encode(),
	);
	let data = client
		.storage(at, &key)
		.map_err(|e| anyhow::anyhow!("job registration storage query failed: {:?}", e))?
		.ok_or_else(|| anyhow::anyhow!("no job registration found for job"))?;

	let cursor = &mut &data.0[..];
	let _script: Vec<u8> = Decode::decode(cursor)
		.map_err(|e| anyhow::anyhow!("failed to decode job registration script: {:?}", e))?;
	let _allowed_sources: Option<Vec<AcurastAccountId>> = Decode::decode(cursor).map_err(|e| {
		anyhow::anyhow!("failed to decode job registration allowed_sources: {:?}", e)
	})?;
	let allow_only_verified_sources: bool = Decode::decode(cursor).map_err(|e| {
		anyhow::anyhow!("failed to decode job registration allow_only_verified_sources: {:?}", e)
	})?;

	Ok(allow_only_verified_sources)
}

/// Start a node with the given parachain `Configuration` and relay chain `Configuration`.
///
fn build_auth_handler<RuntimeApi>(
	client: Arc<ParachainClient<RuntimeApi>>,
) -> tunnel_server::AuthHandler
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	use parity_scale_codec::Decode;
	use sp_blockchain::HeaderBackend;

	Arc::new(move |pubkey: &[u8], custom_data: Option<&[u8]>| {
		let data = custom_data
			.ok_or_else(|| anyhow::anyhow!("missing custom certificate extension data"))?;

		// Decode (JobId<AccountId32>, AccountId32) where JobId = (MultiOrigin<AccountId32>, u128)
		let (job_id, processor_id): (AcurastJobId, AcurastAccountId) =
			Decode::decode(&mut &data[..])
				.map_err(|e| anyhow::anyhow!("failed to SCALE-decode custom data: {:?}", e))?;

		// Query on-chain storage at best block.
		let best_hash = client.info().best_hash;

		// Verify the job has been acknowledged/assigned to this processor.
		let assignment = lookup_assignment(client.as_ref(), best_hash, &processor_id, &job_id)?;

		// Check that the P256 pubkey is present in assignment.pub_keys. The cert's
		// SubjectPublicKey is typically SEC1 uncompressed (65 bytes); the marketplace
		// stores the compressed form (33 bytes), so normalize before lookup.
		let compressed = compress_p256_pubkey(pubkey);
		let pubkey_bounded: pallet_acurast_marketplace::PubKeyBytes =
			compressed.clone().try_into().map_err(|_| {
				anyhow::anyhow!(
					"pubkey is not a valid SEC1 P-256 encoding (got {} bytes after normalization)",
					compressed.len()
				)
			})?;
		let target = pallet_acurast_marketplace::PubKey::SECP256r1(pubkey_bounded);
		if !assignment.pub_keys.contains(&target) {
			return Err(anyhow::anyhow!(
				"pubkey {} not present among {} registered processor key(s) for this assignment",
				hex::encode(&compressed),
				assignment.pub_keys.len()
			));
		}

		// Verify the job registration requires verified sources.
		if !lookup_job_allow_only_verified_sources(client.as_ref(), best_hash, &job_id)? {
			return Err(anyhow::anyhow!(
				"job does not require verified sources (allow_only_verified_sources = false)"
			));
		}

		// Extract the account bytes from the MultiOrigin in the JobId
		let deployer_bytes = match &job_id.0 {
			pallet_acurast::MultiOrigin::Acurast(id) => {
				<AcurastAccountId as AsRef<[u8]>>::as_ref(id).to_vec()
			},
			pallet_acurast::MultiOrigin::AlephZero(id) => {
				<AcurastAccountId as AsRef<[u8]>>::as_ref(id).to_vec()
			},
			pallet_acurast::MultiOrigin::Vara(id) => {
				<AcurastAccountId as AsRef<[u8]>>::as_ref(id).to_vec()
			},
			pallet_acurast::MultiOrigin::AcurastCanary(id) => {
				<AcurastAccountId as AsRef<[u8]>>::as_ref(id).to_vec()
			},
			pallet_acurast::MultiOrigin::Solana(id) => {
				<sp_core::crypto::AccountId32 as AsRef<[u8]>>::as_ref(id).to_vec()
			},
			pallet_acurast::MultiOrigin::Tezos(bytes) => bytes.to_vec(),
			pallet_acurast::MultiOrigin::Ethereum(bytes) => bytes.to_vec(),
			pallet_acurast::MultiOrigin::Ethereum20(id) => id.0.to_vec(),
		};

		Ok(Some(deployer_bytes))
	})
}

/// P2P chain state read from the node's client.
///
/// Calls the P2P runtime API by name, so the node also runs with runtimes that have no P2P pallet:
/// there every call fails and the relay refuses endpoints that are not allowlisted.
struct ClientChainView<RuntimeApi> {
	client: Arc<ParachainClient<RuntimeApi>>,
}

impl<RuntimeApi> acurast_p2p_relay::ChainView for ClientChainView<RuntimeApi>
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	type Hash = Hash;

	fn best_hash(&self) -> Hash {
		use sp_blockchain::HeaderBackend;
		self.client.info().best_hash
	}

	/// Read from storage, without a runtime call: anyone can connect with a fresh key.
	fn is_known(&self, at: Hash, id: &acurast_p2p_relay::EndpointId) -> Result<bool, String> {
		use sc_client_api::StorageProvider;
		for map in P2P_ENDPOINT_MAPS {
			let key = sp_storage::StorageKey(p2p_endpoint_key(map, id));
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
		use sc_client_api::{CallExecutor, ExecutorProvider};

		let output = self
			.client
			.executor()
			.call(at, method, &args.encode(), sp_core::traits::CallContext::Offchain)
			.map_err(|e| format!("{method} failed: {e}"))?;
		R::decode(&mut &output[..]).map_err(|e| format!("{method} returned invalid data: {e}"))
	}
}

/// Storage maps of the P2P pallet keyed by endpoint id with `Blake2_128Concat`: an endpoint is
/// known while it has an entry in one of them.
const P2P_ENDPOINT_MAPS: [&[u8]; 2] = [b"EndpointOwner", b"RelayNodes"];

/// Assignment notices are sent for at most this many blocks of one finality notification, the
/// latest ones: the minimum time between a match and the start of its execution (5 minutes) in
/// blocks. Notices for older blocks would come too late.
const MAX_NOTICE_BLOCKS: usize = 50;

/// `twox_128(pallet) ++ twox_128(map)` of the P2P pallet's storage map `map`.
fn p2p_map_prefix(map: &[u8]) -> Vec<u8> {
	[sp_io::hashing::twox_128(b"AcurastP2p"), sp_io::hashing::twox_128(map)].concat()
}

/// Key of the endpoint `id` in the P2P pallet's storage map `map`.
fn p2p_endpoint_key(map: &[u8], id: &acurast_p2p_relay::EndpointId) -> Vec<u8> {
	[p2p_map_prefix(map).as_slice(), &sp_io::hashing::blake2_128(id), id].concat()
}

/// The endpoint whose entry `key` is, if `key` belongs to one of the maps with `prefixes`.
fn p2p_endpoint_of_key(prefixes: &[Vec<u8>], key: &[u8]) -> Option<acurast_p2p_relay::EndpointId> {
	prefixes.iter().find_map(|prefix| {
		let rest = key.strip_prefix(prefix.as_slice())?;
		(rest.len() == 16 + 32).then(|| rest[16..].try_into().expect("32 bytes"))
	})
}

/// Starts the relay node: the relay, with access control backed by the chain state of
/// `client`, and the node's endpoint. The metrics of the processors' network reports go to
/// `prometheus_registry`.
fn start_p2p_relay<RuntimeApi>(
	setup: acurast_p2p_relay::RelaySetup,
	node_secret: [u8; 32],
	client: Arc<ParachainClient<RuntimeApi>>,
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
	let finalized_blocks = client.finality_notification_stream().flat_map(|n| {
		let blocks: Vec<_> = n.tree_route.iter().copied().chain(std::iter::once(n.hash)).collect();
		let skipped = blocks.len().saturating_sub(MAX_NOTICE_BLOCKS);
		if skipped > 0 {
			log::debug!(target: "p2p-assignments", "No notices for {skipped} older finalized blocks");
		}
		futures::stream::iter(blocks.into_iter().skip(skipped))
	});
	// Endpoints whose registration or relay entry a block deleted. Blocks imported by warp or
	// state sync have no notifications: those endpoints are refused on their next connection.
	let prefixes: Vec<_> = P2P_ENDPOINT_MAPS.iter().map(|map| p2p_map_prefix(map)).collect();
	let removed_endpoints = match client.storage_changes_notification_stream(None, None) {
		Ok(stream) => stream
			.filter_map(move |n| {
				let removed: Vec<_> = n
					.changes
					.iter()
					.filter(|(child, _, value)| child.is_none() && value.is_none())
					.filter_map(|(_, key, _)| p2p_endpoint_of_key(&prefixes, &key.0))
					.collect();
				futures::future::ready((!removed.is_empty()).then_some((n.block, removed)))
			})
			.boxed(),
		Err(e) => {
			log::warn!(target: "p2p-relay", "No storage notifications, removed endpoints stay connected: {e}");
			futures::stream::pending().boxed()
		},
	};
	let chain = Arc::new(ClientChainView { client });
	let tasks = acurast_p2p_relay::tasks(
		setup,
		node_secret,
		chain,
		best_blocks,
		finalized_blocks,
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

/// The node's Ed25519 network key, which is also the identity of its P2P endpoint.
fn node_secret(config: &Configuration) -> sc_service::error::Result<[u8; 32]> {
	let keypair = config.network.node_key.clone().into_keypair()?;
	let secret = keypair.secret();
	secret
		.as_ref()
		.try_into()
		.map_err(|_| sc_service::Error::Other("node key is not 32 bytes".into()))
}

/// This is the actual implementation that is abstract over the executor and the runtime api.
#[sc_tracing::logging::prefix_logs_with("Parachain")]
#[allow(clippy::too_many_arguments)]
async fn start_node_impl<RuntimeApi>(
	parachain_config: Configuration,
	polkadot_config: Configuration,
	collator_options: CollatorOptions,
	para_id: ParaId,
	block_authoring_duration: Duration,
	hwbench: Option<sc_sysinfo::HwBench>,
	tunnel_config: Option<tunnel_server::ServerConfig>,
	p2p_relay: Option<acurast_p2p_relay::RelaySetup>,
) -> sc_service::error::Result<(TaskManager, Arc<ParachainClient<RuntimeApi>>)>
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	let parachain_config = prepare_node_config(parachain_config);
	// The P2P endpoint has the node's network identity, read before the network takes the config.
	let p2p_node_secret = match &p2p_relay {
		Some(_) => Some(node_secret(&parachain_config)?),
		None => None,
	};

	let params = new_partial(&parachain_config)?;
	let (block_import, mut telemetry, telemetry_worker_handle) = params.other;
	let prometheus_registry = parachain_config.prometheus_registry().cloned();
	let net_config = sc_network::config::FullNetworkConfiguration::<
		_,
		_,
		sc_network::NetworkWorker<Block, Hash>,
	>::new(&parachain_config.network, prometheus_registry.clone());

	let client = params.client.clone();
	let backend = params.backend.clone();
	let mut task_manager = params.task_manager;

	let (relay_chain_interface, collator_key, _relay_chain_network, _paranode_rx) =
		build_relay_chain_interface(
			polkadot_config,
			&parachain_config,
			telemetry_worker_handle,
			&mut task_manager,
			collator_options.clone(),
			hwbench.clone(),
		)
		.await
		.map_err(|e| sc_service::Error::Application(Box::new(e)))?;

	let validator = parachain_config.role.is_authority();
	let transaction_pool = params.transaction_pool.clone();
	let import_queue_service = params.import_queue.service();

	let (network, system_rpc_tx, tx_handler_controller, sync_service) =
		build_network(BuildNetworkParams {
			parachain_config: &parachain_config,
			net_config,
			client: client.clone(),
			transaction_pool: transaction_pool.clone(),
			para_id,
			spawn_handle: task_manager.spawn_handle(),
			relay_chain_interface: relay_chain_interface.clone(),
			import_queue: params.import_queue,
			// because of Aura, according to polkadot-sdk node template
			sybil_resistance_level: CollatorSybilResistance::Resistant,
			spawn_essential_handle: task_manager.spawn_essential_handle(),
			metrics: sc_network::NetworkWorker::<Block, Hash>::register_notification_metrics(
				parachain_config.prometheus_config.as_ref().map(|config| &config.registry),
			),
		})
		.await?;

	let collator_peer_id = network.local_peer_id();

	if parachain_config.offchain_worker.enabled {
		use futures::FutureExt;

		let offchain_workers =
			sc_offchain::OffchainWorkers::new(sc_offchain::OffchainWorkerOptions {
				runtime_api_provider: client.clone(),
				keystore: Some(params.keystore_container.keystore()),
				offchain_db: backend.offchain_storage(),
				transaction_pool: Some(OffchainTransactionPoolFactory::new(
					transaction_pool.clone(),
				)),
				network_provider: Arc::new(network.clone()),
				is_validator: parachain_config.role.is_authority(),
				enable_http_requests: false,
				custom_extensions: move |_| vec![],
			})?;
		task_manager.spawn_handle().spawn(
			"offchain-workers-runner",
			"offchain-work",
			offchain_workers.run(client.clone(), task_manager.spawn_handle()).boxed(),
		);
	}

	let rpc_builder = {
		let client = client.clone();
		let transaction_pool = transaction_pool.clone();

		Box::new(move |_| {
			let deps =
				crate::rpc::FullDeps { client: client.clone(), pool: transaction_pool.clone() };

			crate::rpc::create_full::<_, _>(deps).map_err(Into::into)
		})
	};

	sc_service::spawn_tasks(sc_service::SpawnTasksParams {
		rpc_builder,
		client: client.clone(),
		transaction_pool: transaction_pool.clone(),
		task_manager: &mut task_manager,
		config: parachain_config,
		keystore: params.keystore_container.keystore(),
		backend: backend.clone(),
		network: network.clone(),
		sync_service: sync_service.clone(),
		system_rpc_tx,
		tx_handler_controller,
		telemetry: telemetry.as_mut(),
		tracing_execute_block: Some(Arc::new(ParachainTracingExecuteBlock::new(client.clone()))),
	})?;

	if let Some(hwbench) = hwbench {
		sc_sysinfo::print_hwbench(&hwbench);
		// Here you can check whether the hardware meets your chains' requirements. Putting a link
		// in there and swapping out the requirements for your own are probably a good idea. The
		// requirements for a para-chain are dictated by its relay-chain.
		match SUBSTRATE_REFERENCE_HARDWARE.check_hardware(&hwbench, false) {
			Err(err) if validator => {
				log::warn!(
				"⚠️  The hardware does not meet the minimal requirements {} for role 'Authority'.",
				err
			);
			},
			_ => {},
		}

		if let Some(ref mut telemetry) = telemetry {
			let telemetry_handle = telemetry.handle();
			task_manager.spawn_handle().spawn(
				"telemetry_hwbench",
				None,
				sc_sysinfo::initialize_hwbench_telemetry(telemetry_handle, hwbench),
			);
		}
	}

	let announce_block = {
		let sync_service = sync_service.clone();
		Arc::new(move |hash, data| sync_service.announce_block(hash, data))
	};

	let relay_chain_slot_duration = Duration::from_secs(6);

	let overseer_handle = relay_chain_interface
		.overseer_handle()
		.map_err(|e| sc_service::Error::Application(Box::new(e)))?;

	start_relay_chain_tasks(StartRelayChainTasksParams {
		client: client.clone(),
		announce_block: announce_block.clone(),
		para_id,
		relay_chain_interface: relay_chain_interface.clone(),
		task_manager: &mut task_manager,
		da_recovery_profile: if validator {
			DARecoveryProfile::Collator
		} else {
			DARecoveryProfile::FullNode
		},
		import_queue: import_queue_service,
		relay_chain_slot_duration,
		recovery_handle: Box::new(overseer_handle.clone()),
		sync_service: sync_service.clone(),
		prometheus_registry: prometheus_registry.as_ref(),
	})?;

	if validator {
		start_consensus::<RuntimeApi>(
			client.clone(),
			backend,
			block_import,
			prometheus_registry.as_ref(),
			telemetry.as_ref().map(|t| t.handle()),
			&task_manager,
			relay_chain_interface.clone(),
			transaction_pool,
			params.keystore_container.keystore(),
			relay_chain_slot_duration,
			para_id,
			block_authoring_duration,
			collator_key.expect("Command line arguments do not allow this. qed"),
			collator_peer_id,
			overseer_handle,
			announce_block,
		)?;
	}

	if let Some(mut tunnel_config) = tunnel_config {
		tunnel_config.auth_handler = Some(build_auth_handler(client.clone()));
		task_manager.spawn_handle().spawn("tunnel-server", None, async move {
			if let Err(e) = tunnel_server::run(tunnel_config).await {
				log::error!(target: "tunnel-server", "Tunnel server exited with error: {:?}", e);
			}
		});
	}

	if let (Some(p2p_relay), Some(node_secret)) = (p2p_relay, p2p_node_secret) {
		start_p2p_relay(
			p2p_relay,
			node_secret,
			client.clone(),
			&task_manager,
			prometheus_registry.as_ref(),
		);
	}

	Ok((task_manager, client))
}

/// Build the import queue for the parachain runtime.
fn build_import_queue<RuntimeApi>(
	client: Arc<ParachainClient<RuntimeApi>>,
	block_import: ParachainBlockImport<RuntimeApi>,
	config: &Configuration,
	telemetry: Option<TelemetryHandle>,
	task_manager: &TaskManager,
) -> sc_consensus::DefaultImportQueue<Block>
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	cumulus_client_consensus_aura::equivocation_import_queue::fully_verifying_import_queue::<
		sp_consensus_aura::sr25519::AuthorityPair,
		_,
		_,
		_,
		_,
	>(
		client,
		block_import,
		move |_, _| async move {
			let timestamp = sp_timestamp::InherentDataProvider::from_system_time();
			Ok(timestamp)
		},
		&task_manager.spawn_essential_handle(),
		config.prometheus_registry(),
		telemetry,
	)
}

#[allow(clippy::too_many_arguments)]
fn start_consensus<RuntimeApi>(
	client: Arc<ParachainClient<RuntimeApi>>,
	backend: Arc<ParachainBackend>,
	block_import: ParachainBlockImport<RuntimeApi>,
	prometheus_registry: Option<&Registry>,
	telemetry: Option<TelemetryHandle>,
	task_manager: &TaskManager,
	relay_chain_interface: Arc<dyn RelayChainInterface>,
	transaction_pool: Arc<
		sc_transaction_pool::TransactionPoolHandle<Block, ParachainClient<RuntimeApi>>,
	>,
	keystore: KeystorePtr,
	relay_chain_slot_duration: Duration,
	para_id: ParaId,
	block_authoring_duration: Duration,
	collator_key: CollatorPair,
	collator_peer_id: PeerId,
	overseer_handle: OverseerHandle,
	announce_block: Arc<dyn Fn(Hash, Option<Vec<u8>>) + Send + Sync>,
) -> Result<(), sc_service::Error>
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	let proposer = sc_basic_authorship::ProposerFactory::new(
		task_manager.spawn_handle(),
		client.clone(),
		transaction_pool,
		prometheus_registry,
		telemetry.clone(),
	);

	let collator_service = CollatorService::new(
		client.clone(),
		Arc::new(task_manager.spawn_handle()),
		announce_block,
		client.clone(),
	);

	let params = AuraParams {
		create_inherent_data_providers: move |_, ()| async move { Ok(()) },
		block_import,
		para_client: client.clone(),
		para_backend: backend,
		relay_client: relay_chain_interface,
		code_hash_provider: move |block_hash| {
			client.code_at(block_hash).ok().map(|c| ValidationCode::from(c).hash())
		},
		keystore,
		collator_key,
		collator_peer_id,
		para_id,
		overseer_handle,
		relay_chain_slot_duration,
		proposer,
		collator_service,
		authoring_duration: block_authoring_duration,
		reinitialize: false,
		max_pov_percentage: None,
	};

	let fut = aura::run::<Block, sp_consensus_aura::sr25519::AuthorityPair, _, _, _, _, _, _, _, _>(
		params,
	);
	task_manager.spawn_essential_handle().spawn("aura", None, fut);

	Ok(())
}

/// Start a parachain node.
// Rustfmt wants to format the closure with space identation.
#[allow(clippy::too_many_arguments)]
pub async fn start_parachain_node<RuntimeApi>(
	parachain_config: Configuration,
	polkadot_config: Configuration,
	collator_options: CollatorOptions,
	para_id: ParaId,
	block_authoring_duration: Duration,
	// rpc_config: RpcConfig,
	hwbench: Option<sc_sysinfo::HwBench>,
	tunnel_config: Option<tunnel_server::ServerConfig>,
	p2p_relay: Option<acurast_p2p_relay::RelaySetup>,
) -> sc_service::error::Result<(TaskManager, Arc<ParachainClient<RuntimeApi>>)>
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	start_node_impl::<RuntimeApi>(
		parachain_config,
		polkadot_config,
		collator_options,
		para_id,
		block_authoring_duration,
		// rpc_config
		hwbench,
		tunnel_config,
		p2p_relay,
	)
	.await
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A wrong key would make the relay refuse every endpoint.
	#[test]
	fn p2p_endpoint_keys_match_the_pallet() {
		let id = [7; 32];
		assert_eq!(
			p2p_endpoint_key(b"EndpointOwner", &id),
			pallet_acurast_p2p::EndpointOwner::<acurast_kusama_runtime::Runtime>::hashed_key_for(
				id
			)
		);
		assert_eq!(
			p2p_endpoint_key(b"RelayNodes", &id),
			pallet_acurast_p2p::RelayNodes::<acurast_kusama_runtime::Runtime>::hashed_key_for(id)
		);
		assert_eq!(
			p2p_endpoint_key(b"EndpointOwner", &id),
			pallet_acurast_p2p::EndpointOwner::<acurast_rococo_runtime::Runtime>::hashed_key_for(
				id
			)
		);
	}

	#[test]
	fn removed_endpoints_are_read_from_their_keys() {
		let prefixes: Vec<_> = P2P_ENDPOINT_MAPS.iter().map(|map| p2p_map_prefix(map)).collect();
		let id = [7; 32];
		assert_eq!(p2p_endpoint_of_key(&prefixes, &p2p_endpoint_key(b"RelayNodes", &id)), Some(id));
		assert_eq!(
			p2p_endpoint_of_key(&prefixes, &p2p_endpoint_key(b"EndpointReserve", &id)),
			None
		);
		assert_eq!(p2p_endpoint_of_key(&prefixes, &p2p_map_prefix(b"EndpointOwner")), None);
	}
}
