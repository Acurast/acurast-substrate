#![allow(clippy::large_enum_variant)]

use std::{path::PathBuf, time::Duration};

/// Sub-commands supported by the collator.
#[derive(Debug, clap::Subcommand)]
pub enum Subcommand {
	/// Build a chain specification.
	BuildSpec(sc_cli::BuildSpecCmd),

	/// Validate blocks.
	CheckBlock(sc_cli::CheckBlockCmd),

	/// Export blocks.
	ExportBlocks(sc_cli::ExportBlocksCmd),

	/// Export the state of a given block into a chain spec.
	ExportState(sc_cli::ExportStateCmd),

	/// Import blocks.
	ImportBlocks(sc_cli::ImportBlocksCmd),

	/// Revert the chain to a previous state.
	Revert(sc_cli::RevertCmd),

	/// Remove the whole chain.
	PurgeChain(cumulus_client_cli::PurgeChainCmd),

	/// Export the genesis head data of the parachain.
	#[command(alias = "export-genesis-state")]
	ExportGenesisHead(cumulus_client_cli::ExportGenesisHeadCommand),

	/// Export the genesis wasm of the parachain.
	ExportGenesisWasm(cumulus_client_cli::ExportGenesisWasmCommand),

	/// Sub-commands concerned with benchmarking.
	/// The pallet benchmarking moved to the `pallet` sub-command.
	#[command(subcommand)]
	Benchmark(frame_benchmarking_cli::BenchmarkCmd),
}

const AFTER_HELP_EXAMPLE: &str = color_print::cstr!(
	r#"<bold><underline>Examples:</></>
   <bold>acurast-node build-spec --disable-default-bootnode > plain-parachain-chainspec.json</>
           Export a chainspec for a local testnet in json format.
   <bold>acurast-node --chain plain-parachain-chainspec.json --tmp -- --chain rococo-local</>
           Launch a full node with chain specification loaded from plain-parachain-chainspec.json.
   <bold>acurast-node</>
           Launch a full node with default parachain <italic>acurast-local</> and relay chain <italic>rococo-local</>.
   <bold>acurast-node --collator</>
           Launch a collator with default parachain <italic>acurast-local</> and relay chain <italic>rococo-local</>.
 "#
);

#[derive(Debug, clap::Parser)]
#[command(
	propagate_version = true,
	args_conflicts_with_subcommands = true,
	subcommand_negates_reqs = true
)]
#[clap(after_help = AFTER_HELP_EXAMPLE)]
pub struct Cli {
	#[command(subcommand)]
	pub subcommand: Option<Subcommand>,

	#[command(flatten)]
	pub run: RunCmd,

	/// Disable automatic hardware benchmarks.
	///
	/// By default these benchmarks are automatically ran at startup and measure
	/// the CPU speed, the memory bandwidth and the disk speed.
	///
	/// The results are then printed out in the logs, and also sent as part of
	/// telemetry, if telemetry is enabled.
	#[arg(long)]
	pub no_hardware_benchmarks: bool,

	/// Relay chain arguments
	#[arg(raw = true)]
	pub relay_chain_args: Vec<String>,
}

#[derive(Debug, clap::Args)]
pub struct TunnelArgs {
	/// Enable the integrated tunnel server.
	#[arg(long)]
	pub tunnel: bool,

	/// Address to bind the tunnel listeners on.
	#[arg(long, default_value = "0.0.0.0")]
	pub tunnel_bind_addr: String,

	/// Port for QUIC + HTTP/2 agent connections.
	#[arg(long, default_value_t = 4433)]
	pub tunnel_api_port: u16,

	/// Port for public (user-facing) connections. Since tunnel-server 0.1.3 the public
	/// and ALPN listeners are merged onto a single port.
	/// Precedence: --tunnel-port > --tunnel-alpn-port, defaulting to 443.
	#[arg(long)]
	pub tunnel_port: Option<u16>,

	/// DEPRECATED and ignored since tunnel-server 0.1.3 (the public listener now uses the
	/// ALPN port). Accepted for backwards compatibility only. Use --tunnel-port.
	#[arg(long)]
	pub tunnel_pub_port: Option<u16>,

	/// DEPRECATED: use --tunnel-port. Still honored: sets the merged public/ALPN port
	/// when --tunnel-port is not given.
	#[arg(long)]
	pub tunnel_alpn_port: Option<u16>,

	/// Allowed client domain suffixes (e.g. "example.com"). Clients whose domain
	/// does not end with one of these suffixes are rejected. May be specified multiple times.
	#[arg(long)]
	pub tunnel_domain_suffixes: Vec<String>,

	/// Path to PEM certificate chain. When --tunnel-acme-domain is set this is where the
	/// provisioned cert is written/read; without it the cert is used as-is with no auto-renewal.
	#[arg(long)]
	pub tunnel_cert_path: Option<String>,

	/// Path to PEM private key matching --tunnel-cert-path.
	#[arg(long)]
	pub tunnel_key_path: Option<String>,

	/// Server domain for ACME TLS-ALPN-01 provisioning (e.g. "relay.example.com").
	/// When set, the cert at --tunnel-cert-path is server-managed and auto-renewed.
	#[arg(long)]
	pub tunnel_acme_domain: Option<String>,

	/// Contact email for ACME account registration.
	#[arg(long)]
	pub tunnel_acme_email: Option<String>,

	/// Path to persist ACME account credentials.
	#[arg(long, default_value = "server_acme_creds.json")]
	pub tunnel_acme_creds_path: String,

	/// Use Let's Encrypt staging environment (for testing).
	#[arg(long)]
	pub tunnel_acme_staging: bool,

	/// Renew the server ACME cert this many days before expiry.
	#[arg(long, default_value_t = 30)]
	pub tunnel_acme_renew_days: u32,
}

#[derive(Debug, clap::Args)]
pub struct P2pRelayArgs {
	/// Enable the integrated relay of the P2P layer. Relay nodes must not author blocks,
	/// so this cannot be combined with --collator.
	#[arg(long)]
	pub p2p_relay: bool,

	/// Public DNS name of this relay (e.g. "relay.example.com"). Used for the Let's Encrypt
	/// certificate; clients reach the relay at https://<hostname>. With --tunnel it defaults to
	/// --tunnel-acme-domain, whose certificate the relay then uses.
	#[arg(long)]
	pub p2p_relay_hostname: Option<String>,

	/// Port for the relay's plain HTTP listener (captive-portal probe).
	/// Defaults to 80, or 3340 with --p2p-relay-dev.
	#[arg(long)]
	pub p2p_relay_http_port: Option<u16>,

	/// Port for the relay's HTTPS listener. Clients and Let's Encrypt always connect on 443:
	/// set another port only when 443 is forwarded to it (e.g. Docker `-p 443:8443`).
	/// Defaults to 443, or with --tunnel to 3443 on 127.0.0.1, where the tunnel passes the
	/// relay's connections on.
	#[arg(long)]
	pub p2p_relay_https_port: Option<u16>,

	/// UDP port for QUIC address discovery.
	#[arg(long, default_value_t = acurast_p2p_relay::DEFAULT_QUIC_PORT)]
	pub p2p_relay_quic_port: u16,

	/// Directory where the Let's Encrypt certificate is cached.
	/// Defaults to <base-path>/p2p-relay/acme.
	#[arg(long)]
	pub p2p_relay_cert_dir: Option<PathBuf>,

	/// Contact email for the Let's Encrypt account.
	#[arg(long)]
	pub p2p_relay_acme_email: Option<String>,

	/// Use the Let's Encrypt staging environment (for testing).
	#[arg(long)]
	pub p2p_relay_acme_staging: bool,

	/// Optional per-client receive limit in bytes per second (default: unlimited).
	#[arg(long)]
	pub p2p_relay_client_rate: Option<u32>,

	/// EndpointId (hex-encoded Ed25519 public key) allowed to use the relay even though it is not
	/// registered on chain, e.g. for local testing. May be specified multiple times.
	#[arg(long, value_parser = endpoint_id_parser)]
	pub p2p_relay_allow: Vec<[u8; 32]>,

	/// Local testing only: serve the relay over plain HTTP, without TLS and without
	/// QUIC address discovery. Never use on a public node.
	#[arg(long)]
	pub p2p_relay_dev: bool,

	/// UDP port of the node's own P2P endpoint, which serves the registry.
	#[arg(long, default_value_t = acurast_p2p_relay::DEFAULT_ENDPOINT_PORT)]
	pub p2p_port: u16,
}

impl P2pRelayArgs {
	/// Checks the relay options against each other and against the rest of the node setup.
	pub fn validate(&self, is_collator: bool, tunnel: &TunnelArgs) -> Result<(), String> {
		if !self.p2p_relay {
			return Ok(());
		}
		if is_collator {
			return Err("--p2p-relay cannot be combined with --collator: relay nodes must not author blocks".into());
		}
		if self.p2p_relay_dev {
			return Ok(());
		}
		if tunnel.tunnel {
			// The tunnel keeps port 443 and passes the relay's connections on.
			let domain = tunnel.tunnel_acme_domain.as_deref().ok_or(
				"--p2p-relay with --tunnel requires --tunnel-acme-domain: the relay uses the tunnel's certificate",
			)?;
			return match &self.p2p_relay_hostname {
				Some(hostname) if !hostname.eq_ignore_ascii_case(domain) => Err(
					"--p2p-relay-hostname must match --tunnel-acme-domain: the relay uses the tunnel's certificate".into()
				),
				_ => Ok(()),
			};
		}
		if self.p2p_relay_hostname.is_none() {
			return Err(
				"--p2p-relay requires --p2p-relay-hostname (the public DNS name of this relay)"
					.into(),
			);
		}
		if self.p2p_relay_acme_email.is_none() {
			return Err(
				"--p2p-relay requires --p2p-relay-acme-email (Let's Encrypt contact)".into()
			);
		}
		Ok(())
	}
}

impl P2pRelayArgs {
	/// The relay options, with the defaults that depend on the node setup.
	///
	/// Expects options already checked by [`P2pRelayArgs::validate`].
	pub fn relay_options(
		&self,
		tunnel: &TunnelArgs,
		base_path: &std::path::Path,
	) -> acurast_p2p_relay::RelayOptions {
		acurast_p2p_relay::RelayOptions {
			dev: self.p2p_relay_dev,
			hostname: self.p2p_relay_hostname.clone(),
			http_port: self.p2p_relay_http_port,
			https_port: self.p2p_relay_https_port,
			quic_port: self.p2p_relay_quic_port,
			cert_dir: self
				.p2p_relay_cert_dir
				.clone()
				.unwrap_or_else(|| base_path.join("p2p-relay/acme")),
			acme_email: self.p2p_relay_acme_email.clone(),
			acme_staging: self.p2p_relay_acme_staging,
			client_rate: self.p2p_relay_client_rate,
			allow: self.p2p_relay_allow.clone(),
			endpoint_port: self.p2p_port,
			tunnel: tunnel.tunnel.then(|| acurast_p2p_relay::TunnelCert {
				domain: tunnel.tunnel_acme_domain.clone(),
				cert_path: tunnel
					.tunnel_cert_path
					.as_deref()
					.unwrap_or(tunnel_server::DEFAULT_ACME_CERT_PATH)
					.into(),
				key_path: tunnel
					.tunnel_key_path
					.as_deref()
					.unwrap_or(tunnel_server::DEFAULT_ACME_KEY_PATH)
					.into(),
			}),
		}
	}
}

fn endpoint_id_parser(s: &str) -> Result<[u8; 32], String> {
	let bytes = hex::decode(s.trim_start_matches("0x")).map_err(|e| format!("invalid hex: {e}"))?;
	bytes
		.try_into()
		.map_err(|b: Vec<u8>| format!("expected 32 bytes, got {}", b.len()))
}

#[derive(Debug, clap::Parser)]
#[group(skip)]
pub struct RunCmd {
	#[command(flatten)]
	pub run: cumulus_client_cli::RunCmd,

	/// Id of the parachain this collator collates for.
	#[clap(long)]
	pub parachain_id: Option<u32>,

	/// Maximum duration in milliseconds to produce a block
	#[clap(long, default_value = "2000", value_parser=block_authoring_duration_parser)]
	pub block_authoring_duration: Duration,

	#[command(flatten)]
	pub tunnel: TunnelArgs,

	#[command(flatten)]
	pub p2p_relay: P2pRelayArgs,
}

fn block_authoring_duration_parser(s: &str) -> Result<Duration, String> {
	Ok(Duration::from_millis(clap_num::number_range(s, 250, 2_000)?))
}

impl std::ops::Deref for RunCmd {
	type Target = cumulus_client_cli::RunCmd;

	fn deref(&self) -> &Self::Target {
		&self.run
	}
}

#[derive(Debug)]
pub struct RelayChainCli {
	/// The actual relay chain cli object.
	pub base: polkadot_cli::RunCmd,

	/// Optional chain id that should be passed to the relay chain.
	pub chain_id: Option<String>,

	/// The base path that should be used by the relay chain.
	pub base_path: Option<PathBuf>,
}

impl RelayChainCli {
	/// Parse the relay chain CLI parameters using the para chain `Configuration`.
	pub fn new<'a>(
		para_config: &sc_service::Configuration,
		relay_chain_args: impl Iterator<Item = &'a String>,
	) -> Self {
		let extension = crate::chain_spec::Extensions::try_get(&*para_config.chain_spec);
		let chain_id = extension.map(|e| e.relay_chain.clone());
		let base_path = para_config.base_path.path().join("polkadot");
		Self {
			base_path: Some(base_path),
			chain_id,
			base: clap::Parser::parse_from(relay_chain_args),
		}
	}
}
