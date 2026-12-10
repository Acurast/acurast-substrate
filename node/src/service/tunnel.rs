//! The tunnel relay: authorization of agents against the chain, and their disconnection when
//! finalized blocks revoke it.

use std::sync::Arc;

use acurast_runtime_common::{opaque::Block, types::Hash};
use sc_client_api::StorageProvider;
use sp_api::ConstructRuntimeApi;
use sp_blockchain::HeaderBackend;

use super::events::{block_items, finalized_blocks};
use super::{storage_key, ParachainBackend, ParachainClient};
use crate::client::RuntimeApiCollection;

/// Starts the tunnel relay with `config`: agents are authorized against the chain state of
/// `client`, and disconnected when finalized blocks revoke what they were authorized for.
pub(super) fn start<RuntimeApi>(
	mut config: tunnel_server::ServerConfig,
	client: Arc<ParachainClient<RuntimeApi>>,
	sync_oracle: Arc<dyn sp_consensus::SyncOracle + Send + Sync>,
	task_manager: &sc_service::TaskManager,
) where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	config.auth_handler = Some(build_auth_handler(client.clone(), sync_oracle));
	let agent_control = tunnel_server::AgentControl::new();
	config.agent_control = Some(agent_control.clone());
	// Blocking: a notification after a long finality gap reads the events of every block in it.
	task_manager.spawn_handle().spawn_blocking(
		"tunnel-agent-revocations",
		None,
		terminate_revoked_tunnel_agents(client, agent_control),
	);
	task_manager.spawn_handle().spawn("tunnel-server", None, async move {
		if let Err(e) = tunnel_server::run(config).await {
			log::error!(target: "tunnel-server", "Tunnel server exited with error: {:?}", e);
		}
	});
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

/// The job and processor in the agent's certificate extension data.
fn agent_job(req: &tunnel_server::AuthRequest) -> anyhow::Result<(AcurastJobId, AcurastAccountId)> {
	use parity_scale_codec::Decode;
	let data = req
		.custom_data
		.as_deref()
		.ok_or_else(|| anyhow::anyhow!("missing custom certificate extension data"))?;
	// JobId = (MultiOrigin<AccountId32>, u128)
	Decode::decode(&mut &data[..])
		.map_err(|e| anyhow::anyhow!("failed to SCALE-decode custom data: {:?}", e))
}

/// `domain` and each of its parent domains, longest first.
fn host_and_parents(domain: &str) -> impl Iterator<Item = &str> {
	std::iter::successors(Some(domain), |host| host.split_once('.').map(|(_, parent)| parent))
}

/// Look up the marketplace `Assignment` for a `(processor, job)` pair, i.e. verify the job
/// has been acknowledged/assigned to this processor.
///
/// Reads `AcurastMarketplace::StoredMatches`, a double map keyed by the processor account and
/// the full `JobId`.
fn lookup_assignment(
	client: &impl StorageProvider<Block, ParachainBackend>,
	at: Hash,
	processor_id: &AcurastAccountId,
	job_id: &AcurastJobId,
) -> anyhow::Result<pallet_acurast_marketplace::Assignment<u128>> {
	use parity_scale_codec::{Decode, Encode};

	let key = storage_key(
		b"AcurastMarketplace",
		b"StoredMatches",
		&[&processor_id.encode(), &job_id.encode()],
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
fn lookup_job_allow_only_verified_sources(
	client: &impl StorageProvider<Block, ParachainBackend>,
	at: Hash,
	job_id: &AcurastJobId,
) -> anyhow::Result<bool> {
	use parity_scale_codec::{Decode, Encode};

	let key = storage_key(
		b"Acurast",
		b"StoredJobRegistration",
		&[&job_id.0.encode(), &job_id.1.encode()],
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

/// Owner of the named domain `<label>.<zone suffix>`, claimed in the domains pallet.
fn lookup_domain_owner(
	client: &impl StorageProvider<Block, ParachainBackend>,
	at: Hash,
	domain: &str,
) -> anyhow::Result<AcurastAccountId> {
	use parity_scale_codec::{Decode, Encode};

	let (label, suffix) = domain
		.split_once('.')
		.ok_or_else(|| anyhow::anyhow!("domain {domain} has no zone suffix"))?;
	let zone = client
		.storage(at, &storage_key(b"AcurastDomains", b"ZoneIdOf", &[&suffix.as_bytes().encode()]))
		.map_err(|e| anyhow::anyhow!("zone storage query failed: {:?}", e))?
		.ok_or_else(|| anyhow::anyhow!("no zone with suffix {suffix}"))?;
	let zone_id: u16 = Decode::decode(&mut &zone.0[..])
		.map_err(|e| anyhow::anyhow!("failed to decode zone id: {:?}", e))?;
	let reservation = client
		.storage(
			at,
			&storage_key(
				b"AcurastDomains",
				b"Reservations",
				&[&zone_id.encode(), &label.as_bytes().encode()],
			),
		)
		.map_err(|e| anyhow::anyhow!("reservation storage query failed: {:?}", e))?
		.ok_or_else(|| anyhow::anyhow!("label {label} is not claimed in zone {suffix}"))?;
	// `owner` is the first field of `Reservation`.
	Decode::decode(&mut &reservation.0[..])
		.map_err(|e| anyhow::anyhow!("failed to decode reservation owner: {:?}", e))
}

/// Fails if the deny lists of the domains pallet refuse `deployer` or `domain`. A denied host
/// also denies all its subdomains.
fn ensure_not_denied(
	client: &impl StorageProvider<Block, ParachainBackend>,
	at: Hash,
	deployer: &pallet_acurast::MultiOrigin<AcurastAccountId>,
	domain: &str,
) -> anyhow::Result<()> {
	use parity_scale_codec::Encode;

	let exists = |key: sp_storage::StorageKey| {
		client
			.storage(at, &key)
			.map(|v| v.is_some())
			.map_err(|e| anyhow::anyhow!("deny list storage query failed: {:?}", e))
	};
	// The deny list holds Acurast accounts only.
	if let pallet_acurast::MultiOrigin::Acurast(id) = deployer {
		if exists(storage_key(b"AcurastDomains", b"DeniedDeployers", &[&id.encode()]))? {
			anyhow::bail!("deployer {id} is denied");
		}
	}
	for host in host_and_parents(domain) {
		if exists(storage_key(b"AcurastDomains", b"DeniedHosts", &[&host.as_bytes().encode()]))? {
			anyhow::bail!("host {host} is denied");
		}
	}
	Ok(())
}

type Revocation = pallet_acurast_domains::Revocation<AcurastAccountId>;

/// What the revocations of a finalized notification end, in the terms of a
/// [`tunnel_server::AuthRequest`]. Collected so a notification checks each agent once.
#[derive(Debug, Default)]
struct Revoked {
	domains: std::collections::HashSet<String>,
	/// Each also covers its subdomains.
	hosts: std::collections::HashSet<String>,
	deployers: std::collections::HashSet<AcurastAccountId>,
}

impl Revoked {
	fn is_empty(&self) -> bool {
		self.domains.is_empty() && self.hosts.is_empty() && self.deployers.is_empty()
	}

	/// Whether the agent of `req` loses what it was authorized for.
	fn revokes(&self, req: &tunnel_server::AuthRequest) -> bool {
		if self.domains.contains(&req.domain) {
			return true;
		}
		if !self.hosts.is_empty() && host_and_parents(&req.domain).any(|h| self.hosts.contains(h)) {
			return true;
		}
		// The deny list holds Acurast accounts only.
		!self.deployers.is_empty()
			&& matches!(
				agent_job(req),
				Ok(((pallet_acurast::MultiOrigin::Acurast(id), _), _)) if self.deployers.contains(&id)
			)
	}

	/// Adds what a revocation of the block `at` ends.
	fn add(
		&mut self,
		client: &(impl StorageProvider<Block, ParachainBackend> + HeaderBackend<Block>),
		at: Hash,
		revocation: Revocation,
	) -> anyhow::Result<()> {
		match revocation {
			Revocation::Domain { zone_id, label } => {
				self.domains.insert(revoked_domain(client, at, zone_id, &label)?);
			},
			Revocation::Host(host) => {
				self.hosts.insert(String::from_utf8(host.into_inner())?);
			},
			Revocation::Deployer(deployer) => {
				self.deployers.insert(deployer);
			},
		}
		Ok(())
	}
}

/// The named domain `<label>.<zone suffix>` released or transferred in block `at`.
fn revoked_domain(
	client: &(impl StorageProvider<Block, ParachainBackend> + HeaderBackend<Block>),
	at: Hash,
	zone_id: u16,
	label: &[u8],
) -> anyhow::Result<String> {
	use parity_scale_codec::{Decode, Encode};

	// Read at the parent: the block may remove the zone after releasing its last label.
	let parent = client
		.header(at)?
		.ok_or_else(|| anyhow::anyhow!("no header for block {at}"))?
		.parent_hash;
	let zone = client
		.storage(parent, &storage_key(b"AcurastDomains", b"Zones", &[&zone_id.encode()]))?
		.ok_or_else(|| anyhow::anyhow!("no zone {zone_id}"))?;
	// `suffix` is the first field of `Zone`.
	let suffix = Vec::<u8>::decode(&mut &zone.0[..])?;
	Ok(format!("{}.{}", String::from_utf8_lossy(label), String::from_utf8_lossy(&suffix)))
}

/// Disconnects the tunnel agents a finalized block revokes: their named domain was released or
/// transferred, or their host or deployer denied, and the latest finalized state no longer
/// authorizes them. Revocations that cannot be read are logged and disconnect no one.
///
/// Job ends are left out: the processor disconnects its agent itself, and one that does not could
/// already serve anything on the domain during the job.
async fn terminate_revoked_tunnel_agents<RuntimeApi>(
	client: Arc<ParachainClient<RuntimeApi>>,
	agent_control: tunnel_server::AgentControl,
) where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	use futures::StreamExt;
	use sc_client_api::BlockchainEvents;

	let mut finalized = client.finality_notification_stream();
	while let Some(notification) = finalized.next().await {
		let mut revoked = Revoked::default();
		for at in finalized_blocks(&notification) {
			let revocations = block_items::<
				dyn pallet_acurast_domains::runtime_api::DomainsApi<Block, AcurastAccountId>,
				_,
				Revocation,
			>(
				client.as_ref(),
				at,
				pallet_acurast_domains::REVOCATION_TOPIC,
				"DomainsApi_revocations",
				"tunnel-server",
			);
			for revocation in revocations {
				if let Err(e) = revoked.add(client.as_ref(), at, revocation) {
					log::warn!(target: "tunnel-server", "Cannot resolve a revocation in block {at}: {e:#}");
				}
			}
		}
		if revoked.is_empty() {
			continue;
		}
		// Re-authorized at the latest finalized state, which spares agents authorized again since
		// the revocation, e.g. those of a domain's new owner.
		let terminated = agent_control.terminate(|req| {
			revoked.revokes(req) && authorize_agent(client.as_ref(), req).is_err()
		});
		if terminated > 0 {
			log::info!(target: "tunnel-server", "Disconnected {terminated} tunnel agent(s): {revoked:?} revoked up to block {}", notification.hash);
		}
	}
}

/// Builds the tunnel relay's auth handler, which authorizes agents with [`authorize_agent`].
///
/// Refuses every agent while the node is major-syncing: its finalized state is old, and the
/// revocations in the blocks it catches up on may be missed, see
/// [`terminate_revoked_tunnel_agents`].
fn build_auth_handler<RuntimeApi>(
	client: Arc<ParachainClient<RuntimeApi>>,
	sync_oracle: Arc<dyn sp_consensus::SyncOracle + Send + Sync>,
) -> tunnel_server::AuthHandler
where
	RuntimeApi: ConstructRuntimeApi<Block, ParachainClient<RuntimeApi>> + Send + Sync + 'static,
	RuntimeApi::RuntimeApi: RuntimeApiCollection,
{
	Arc::new(move |req: Arc<tunnel_server::AuthRequest>| -> tunnel_server::BoxFuture<'static, anyhow::Result<Option<Vec<u8>>>> {
		let client = client.clone();
		let syncing = sync_oracle.is_major_syncing();
		Box::pin(async move {
			if syncing {
				anyhow::bail!("node is syncing");
			}
			authorize_agent(client.as_ref(), &req)
		})
	})
}

/// Authorizes an agent connecting to the tunnel relay. See [`tunnel_server::AuthHandler`].
fn authorize_agent(
	client: &(impl StorageProvider<Block, ParachainBackend> + HeaderBackend<Block>),
	req: &tunnel_server::AuthRequest,
) -> anyhow::Result<Option<Vec<u8>>> {
	let (job_id, processor_id) = agent_job(req)?;
	// Read finalized state, the state the revocations in `terminate_revoked_tunnel_agents` come from.
	let finalized_hash = client.info().finalized_hash;

	// Verify the job has been acknowledged/assigned to this processor.
	let assignment = lookup_assignment(client, finalized_hash, &processor_id, &job_id)?;

	// Check that the P256 pubkey is present in assignment.pub_keys. The cert's
	// SubjectPublicKey is typically SEC1 uncompressed (65 bytes); the marketplace
	// stores the compressed form (33 bytes), so normalize before lookup.
	let compressed = compress_p256_pubkey(&req.agent_pubkey);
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
	if !lookup_job_allow_only_verified_sources(client, finalized_hash, &job_id)? {
		return Err(anyhow::anyhow!(
			"job does not require verified sources (allow_only_verified_sources = false)"
		));
	}

	// The relay checks only which key signed a named domain, never that it owns the label: the
	// label must be claimed on chain by the job's deployer.
	if req.named {
		let pallet_acurast::MultiOrigin::Acurast(deployer) = &job_id.0 else {
			anyhow::bail!(
				"named domain {} needs a job deployed from an Acurast account",
				req.domain
			);
		};
		let owner = lookup_domain_owner(client, finalized_hash, &req.domain)?;
		if owner != *deployer {
			anyhow::bail!("named domain {} is not owned by the job's deployer", req.domain);
		}
	}

	ensure_not_denied(client, finalized_hash, &job_id.0, &req.domain)?;

	// Extract the account bytes from the MultiOrigin in the JobId
	use pallet_acurast::MultiOrigin;
	let deployer_bytes = match &job_id.0 {
		MultiOrigin::Acurast(id)
		| MultiOrigin::AlephZero(id)
		| MultiOrigin::Vara(id)
		| MultiOrigin::AcurastCanary(id)
		| MultiOrigin::Solana(id) => AsRef::<[u8]>::as_ref(id).to_vec(),
		MultiOrigin::Tezos(bytes) => bytes.to_vec(),
		MultiOrigin::Ethereum(bytes) => bytes.to_vec(),
		MultiOrigin::Ethereum20(id) => id.0.to_vec(),
	};

	Ok(Some(deployer_bytes))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A wrong key would refuse every named domain.
	#[test]
	fn domain_keys_match_the_pallet() {
		use pallet_acurast_domains::{
			DeniedDeployers, DeniedHosts, Host, Label, Reservation, Reservations, Suffix, Zone,
			ZoneIdOf, Zones,
		};
		use parity_scale_codec::{Decode, Encode};
		type Runtime = acurast_kusama_runtime::Runtime;

		let suffix = Suffix::try_from(b"acu.run".to_vec()).unwrap();
		assert_eq!(
			storage_key(b"AcurastDomains", b"ZoneIdOf", &[&"acu.run".as_bytes().encode()]).0,
			ZoneIdOf::<Runtime>::hashed_key_for(suffix)
		);
		let host = Host::try_from(b"app.example.com".to_vec()).unwrap();
		assert_eq!(
			storage_key(
				b"AcurastDomains",
				b"DeniedHosts",
				&[&"app.example.com".as_bytes().encode()]
			)
			.0,
			DeniedHosts::<Runtime>::hashed_key_for(host)
		);
		let deployer = AcurastAccountId::new([4; 32]);
		assert_eq!(
			storage_key(b"AcurastDomains", b"DeniedDeployers", &[&deployer.encode()]).0,
			DeniedDeployers::<Runtime>::hashed_key_for(deployer)
		);
		let label = Label::try_from(b"myapp".to_vec()).unwrap();
		assert_eq!(
			storage_key(
				b"AcurastDomains",
				b"Reservations",
				&[&3u16.encode(), &"myapp".as_bytes().encode()]
			)
			.0,
			Reservations::<Runtime>::hashed_key_for(3, label)
		);

		assert_eq!(
			storage_key(b"System", b"Events", &[]).0,
			hex::decode("26aa394eea5630e07c48ae0c9558cef780d41e5e16056765bc8461851072c9d7")
				.unwrap()
		);

		let owner = AcurastAccountId::new([5; 32]);
		let reservation = Reservation {
			owner: owner.clone(),
			deposit: 7u128,
			registered_at: 9u32,
			pending_owner: Some(AcurastAccountId::new([6; 32])),
		};
		assert_eq!(AcurastAccountId::decode(&mut &reservation.encode()[..]).unwrap(), owner);

		assert_eq!(
			storage_key(b"AcurastDomains", b"Zones", &[&3u16.encode()]).0,
			Zones::<Runtime>::hashed_key_for(3)
		);
		let zone = Zone {
			suffix: Suffix::try_from(b"acu.run".to_vec()).unwrap(),
			deposit: 7u128,
			active: true,
		};
		assert_eq!(Vec::<u8>::decode(&mut &zone.encode()[..]).unwrap(), b"acu.run".to_vec());
	}

	#[test]
	fn revocations_select_the_agents_they_end() {
		use parity_scale_codec::Encode;

		let owner = AcurastAccountId::new([1; 32]);
		let denied = AcurastAccountId::new([2; 32]);
		let agent = |domain: &str, deployer: &AcurastAccountId| {
			let job: AcurastJobId = (pallet_acurast::MultiOrigin::Acurast(deployer.clone()), 7);
			tunnel_server::AuthRequest {
				agent_pubkey: vec![],
				custom_data: Some((job, AcurastAccountId::new([9; 32])).encode()),
				domain: domain.into(),
				named: true,
				identity_pubkey: vec![],
			}
		};
		let revoked = Revoked {
			domains: ["myapp.acu.run".to_string()].into(),
			hosts: ["evil.com".to_string()].into(),
			deployers: [denied.clone()].into(),
		};
		assert!(revoked.revokes(&agent("myapp.acu.run", &owner)));
		assert!(!revoked.revokes(&agent("myapp2.acu.run", &owner)));
		assert!(!revoked.revokes(&agent("myapp.other.run", &owner)));
		assert!(revoked.revokes(&agent("evil.com", &owner)));
		assert!(revoked.revokes(&agent("a.b.evil.com", &owner)));
		assert!(!revoked.revokes(&agent("notevil.com", &owner)));
		assert!(!revoked.revokes(&agent("evil.com.au", &owner)));
		assert!(revoked.revokes(&agent("a.acu.run", &denied)));
		assert!(!revoked.revokes(&agent("a.acu.run", &owner)));
	}
}
