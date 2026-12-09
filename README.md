# Acurast

Acurast Substrate is a [Cumulus](https://github.com/paritytech/cumulus/)-based parachain. The [Cumulus Parachain Template](https://github.com/paritytech/cumulus/tree/master/parachain-template) was used as the base for the node and runtime implementation.

To learn more about Acurast please visit the [website](https://acurast.com/) and [documentation](https://docs.acurast.com/).

## Integrations

Pallets and crates relevant for third, party integrations.

- [Acurast P256 crypto](p256-crypto/README.md): Crates providing crypto primitives to support p256 signatures in substrate
- [ink contracts for substrate-based chains](./ink/README.md):

## Acurast Protocol

Acurast Protocol specific pallets.

- [Acurast Pallet](pallets/acurast/README.md): Main pallet integrated by the Acurast parachain
- [Acurast Marketplace Pallet](pallets/marketplace/README.md): Acurast marketplace functionality integrated by the Acurast parachain

## Build for rococo

```sh
cargo build --release

# or

make build-release
```

### Build for Kusama

```sh
cargo build --no-default-features --features "acurast-kusama,std" --release

# or

make build-kusama-release
```

## Run

### Using Zombienet

```sh
export PATH="$PATH:<absolute_path>/polkadot/target/release"
make start
```

### Manual steps

First build the plain chain spec:

```
./target/release/acurast-node build-spec --disable-default-bootnode > acurast-local-parachain-plain.json
```

In `acurast-local-parachain-plain.json` set the parachain id to 2000 by:

- changing the value of `para_id` at the root level
- changing the value at `genesis.runtime.parachainInfo.parachainId`

Then create the raw version of the chain spec:

```
./target/release/acurast-node build-spec --chain acurast-local-parachain-plain.json --raw --disable-default-bootnode > acurast-local-parachain-2000-raw.json
```

Now run the node with the following command:

```
RUST_LOG=runtime=trace ./target/release/acurast-node --alice --collator --force-authoring --chain acurast-local-parachain-2000-raw.json --base-path /tmp/parachain/alice --rpc-port 8080 --port 40333 --ws-port 8844 --unsafe-rpc-external --unsafe-ws-external --rpc-cors all -- --execution wasm --chain ../polkadot/acurast-local-raw.json --port 30343 --ws-port 9977
```

The above command assumes that there is a rococo relay chain with the raw spec at `../polkadot/acurast-local-raw.json`.

See substrate tutorials on how to setup the replay chain and connect a parachain to it:

- [Start a local relay chain](https://docs.substrate.io/tutorials/connect-other-chains/local-relay/)
- [Connect a local parachain](https://docs.substrate.io/tutorials/connect-other-chains/local-parachain/)

## P2P relay

A full node can also serve as a relay for the Acurast P2P layer: processors keep a connection to it, it introduces peers to each other and forwards their traffic when no direct path is possible, and it tells clients their public address.

Relay nodes must not author blocks: `--p2p-relay` is refused together with `--collator`. To run it next to the tunnel, see below.

### Requirements

- A public DNS name pointing to the node (used for the Let's Encrypt certificate).
- Open ports:

| port | protocol | use |
|---|---|---|
| 80 | TCP | plain HTTP (captive-portal probe) |
| 443 | TCP | relay over HTTPS; Let's Encrypt challenge |
| 7842 | UDP | public address discovery |

- `ulimit -n` of at least 65536 (every connected processor holds a connection).

### Run

```
./target/release/acurast-node <usual node options> \
  --p2p-relay \
  --p2p-relay-hostname relay.example.com \
  --p2p-relay-acme-email ops@example.com
```

The relay admits only endpoints registered on chain (`register_endpoint` of the P2P pallet) and the relay nodes listed by the Council; an endpoint removed on chain is refused from the next block on, and its open connections are closed when the node imports the block that removed it. `--p2p-relay-allow <endpoint-id>` (hex-encoded Ed25519 public key, repeatable) admits extra endpoints without registration, e.g. for testing. On a chain whose runtime has no P2P pallet, only those endpoints are admitted. At start and whenever it changes, the node logs whether `https://<hostname>` is listed on chain; the relay serves endpoints either way. The certificate is cached in `<base-path>/p2p-relay/acme` (`--p2p-relay-cert-dir`); use `--p2p-relay-acme-staging` while testing to avoid Let's Encrypt rate limits. Other options: `--p2p-relay-http-port`, `--p2p-relay-https-port`, `--p2p-relay-quic-port`, `--p2p-relay-client-rate` (see `--help`).

A relay node also runs its own P2P endpoint, identified by the node key: its endpoint id is the one to list on chain, and the node logs it at start. It is reached through this node's relay, uses UDP port 7843 (`--p2p-port`) for direct connections, and serves the registry: registered endpoints publish there where they can be reached, and peers look them up by endpoint id.

### Run next to the tunnel

The relay and the tunnel (`--tunnel`) can run on the same node. The tunnel keeps TCP port 443 and passes the relay's connections, recognised by their TLS server name, unchanged to the relay on `127.0.0.1:3443` (`--p2p-relay-https-port`). The relay serves the tunnel's ACME certificate, so its hostname is `--tunnel-acme-domain` (`--p2p-relay-hostname` may be omitted, or must match) and `--p2p-relay-acme-email` is not needed. The relay waits for the tunnel's certificate at start and picks it up again when the tunnel renews it.

```
./target/release/acurast-node <usual node options> \
  --tunnel \
  --tunnel-acme-domain relay.example.com \
  --tunnel-acme-email ops@example.com \
  --p2p-relay
```

### Run with Docker

The image runs the node as the unprivileged user `app`, which cannot bind ports below 1024. Let the relay listen on high ports inside the container and let Docker forward the public ports to them; clients and Let's Encrypt still connect on 80 and 443:

```
docker run \
  -p 80:8080 -p 443:8443 -p 7842:7842/udp -p 7843:7843/udp \
  --ulimit nofile=65536:65536 \
  -v <host-data-dir>:/data \
  <acurast-node-image> <usual node options> \
  --p2p-relay \
  --p2p-relay-hostname relay.example.com \
  --p2p-relay-acme-email ops@example.com \
  --p2p-relay-http-port 8080 \
  --p2p-relay-https-port 8443
```

Keep the node's base path (here `--base-path /data` among the usual node options) on a volume, so the certificate in `<base-path>/p2p-relay/acme` survives restarts; otherwise a new certificate is requested from Let's Encrypt on every start.

### Check

```
cargo run -p acurast-node --example p2p-relay-check -- https://relay.example.com
```

The first run generates a key and prints its endpoint id: register it on chain (or add it with `--p2p-relay-allow` and restart the node), then run again with `--secret <secret>`. The check reports whether the relay admits the endpoint and the public address the relay returns.

For local development, `--p2p-relay-dev` serves the relay over plain HTTP on port 3340 (no TLS, no address discovery); check it with `http://127.0.0.1:3340`.
