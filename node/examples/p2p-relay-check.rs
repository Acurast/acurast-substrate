//! Checks an Acurast P2P relay started with `--p2p-relay`.
//!
//! 1. Connects to the relay with an endpoint key and reports whether the relay admits it.
//! 2. For https relays, asks the relay for this machine's public address.
//!
//! Without `--secret`, a new key is generated and printed: register its EndpointId on chain (or
//! add it to the node with `--p2p-relay-allow <endpoint-id>`), then run again with
//! `--secret <secret>`.
//!
//! ```text
//! cargo run -p acurast-node --example p2p-relay-check -- https://relay.example.com
//! cargo run -p acurast-node --example p2p-relay-check -- http://127.0.0.1:3340 --secret <hex>
//! ```

use std::{
	net::{Ipv4Addr, SocketAddr},
	sync::Arc,
	time::Duration,
};

use clap::Parser;
use futures::StreamExt;
use iroh_base::{RelayUrl, SecretKey};
use iroh_dns::dns::DnsResolver;
use iroh_relay::{client::ClientBuilder, quic::QuicClient, tls::CaTlsConfig};

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Parser)]
struct Args {
	/// Relay URL, e.g. https://relay.example.com (or http://127.0.0.1:3340 with --p2p-relay-dev).
	relay_url: RelayUrl,

	/// Hex-encoded endpoint secret key. A new one is generated when omitted.
	#[arg(long)]
	secret: Option<String>,

	/// UDP port of the relay's QUIC address discovery.
	#[arg(long, default_value_t = 7842)]
	quic_port: u16,

	/// PEM certificate to trust instead of the usual roots, e.g. the self-signed certificate of
	/// a local test relay.
	#[arg(long)]
	root_cert: Option<std::path::PathBuf>,

	/// Stay connected this many seconds once admitted, and report whether the relay closes the
	/// connection in that time.
	#[arg(long)]
	hold: Option<u64>,
}

#[tokio::main]
async fn main() -> Result<(), String> {
	let args = Args::parse();
	let provider = Arc::new(rustls::crypto::ring::default_provider());
	let _ = provider.as_ref().clone().install_default();

	let secret = match &args.secret {
		Some(hex_secret) => {
			let bytes: [u8; 32] = hex::decode(hex_secret.trim_start_matches("0x"))
				.map_err(|e| format!("invalid --secret: {e}"))?
				.try_into()
				.map_err(|_| "invalid --secret: expected 32 bytes".to_string())?;
			SecretKey::from_bytes(&bytes)
		},
		None => {
			let secret = SecretKey::generate();
			println!("Generated a new key.");
			println!("  secret:      {}", hex::encode(secret.to_bytes()));
			secret
		},
	};
	println!("  endpoint id: {}", hex::encode(secret.public().as_bytes()));

	let roots = match &args.root_cert {
		Some(path) => {
			use rustls::pki_types::{pem::PemObject, CertificateDer};
			let certs = CertificateDer::pem_file_iter(path)
				.and_then(|certs| certs.collect::<Result<Vec<_>, _>>())
				.map_err(|e| format!("invalid --root-cert {}: {e}", path.display()))?;
			CaTlsConfig::custom_roots(certs)
		},
		None => CaTlsConfig::default(),
	};
	let tls = roots.client_config(provider).map_err(|e| format!("TLS setup failed: {e}"))?;

	// 1. Relay admission.
	let relay = ClientBuilder::new(args.relay_url.clone(), secret, DnsResolver::new())
		.tls_client_config(tls.clone());
	match tokio::time::timeout(TIMEOUT, relay.connect()).await {
		Ok(Ok(mut client)) => {
			println!("[ok]   relay {} admitted this endpoint", args.relay_url);
			if let Some(secs) = args.hold {
				let closed = tokio::time::timeout(Duration::from_secs(secs), async {
					use futures::SinkExt;
					use iroh_relay::protos::relay::{ClientToRelayMsg, RelayToClientMsg};
					while let Some(Ok(msg)) = client.next().await {
						if let RelayToClientMsg::Ping(data) = msg {
							if client.send(ClientToRelayMsg::Pong(data)).await.is_err() {
								break;
							}
						}
					}
				});
				match closed.await {
					Ok(()) => println!("[closed] relay closed the connection"),
					Err(_) => println!("[open] still connected after {secs}s"),
				}
			}
		},
		Ok(Err(e)) => println!("[fail] relay {} refused or failed: {e}", args.relay_url),
		Err(_) => println!("[fail] relay {} did not answer within {TIMEOUT:?}", args.relay_url),
	}

	// 2. QUIC address discovery (needs TLS, so only for https relays).
	if args.relay_url.scheme() != "https" {
		println!("[skip] QUIC address discovery needs an https relay");
		return Ok(());
	}
	let host = args.relay_url.host_str().ok_or("relay URL has no host")?.to_string();
	match tokio::time::timeout(TIMEOUT, public_address(tls, &host, args.quic_port)).await {
		Ok(Ok(addr)) => println!("[ok]   QUIC address discovery: public address {addr}"),
		Ok(Err(e)) => println!("[fail] QUIC address discovery: {e}"),
		Err(_) => println!("[fail] QUIC address discovery did not answer within {TIMEOUT:?}"),
	}
	Ok(())
}

async fn public_address(
	tls: rustls::ClientConfig,
	host: &str,
	port: u16,
) -> Result<SocketAddr, String> {
	let server = tokio::net::lookup_host((host, port))
		.await
		.map_err(|e| format!("cannot resolve {host}: {e}"))?
		.find(|addr| addr.is_ipv4())
		.ok_or_else(|| format!("no IPv4 address for {host}"))?;
	let endpoint = noq::Endpoint::client(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))
		.map_err(|e| format!("cannot open UDP socket: {e}"))?;
	let conn = QuicClient::new(endpoint, tls)
		.create_conn(server, host)
		.await
		.map_err(|e| format!("cannot connect to {server}: {e}"))?;
	let addr = conn
		.observed_external_addr()
		.next()
		.await
		.ok_or("relay did not report an address")?;
	conn.close(0u32.into(), b"done");
	Ok(SocketAddr::new(addr.ip().to_canonical(), addr.port()))
}
