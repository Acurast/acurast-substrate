// Demo: against the local P2P network (zombienet/p2p-relay.toml, see ../README.md), show that
// the relay admits an endpoint only while it is registered on chain or listed as relay node.
//
//   cd zombienet/examples
//   npm init -y && npm install @polkadot/api
//   node p2p-relay-demo.mjs
//
// Needs the relay check tool: `cargo build --release -p acurast-node --example p2p-relay-check`.
// Parachain RPC/WS defaults to ws://127.0.0.1:8082, the relay node's to ws://127.0.0.1:8084.

import { execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { ApiPromise, WsProvider, Keyring } from '@polkadot/api';
import { cryptoWaitReady } from '@polkadot/util-crypto';
import { u8aConcat, stringToU8a, u8aToHex } from '@polkadot/util';

const WS = process.env.ACURAST_WS || 'ws://127.0.0.1:8082';
const RELAY_NODE_WS = process.env.RELAY_NODE_WS || 'ws://127.0.0.1:8084';
const RELAY_URL = process.env.RELAY_URL || 'http://127.0.0.1:3340';
const CHECK_BIN =
  process.env.CHECK_BIN ||
  fileURLToPath(new URL('../../target/release/examples/p2p-relay-check', import.meta.url));
// Prefix of the message an endpoint key signs to prove it belongs to the registering account.
const TAG_REGISTER = 'acurast/p2p/register/v1';

await cryptoWaitReady();
const api = await ApiPromise.create({ provider: new WsProvider(WS), noInitWarn: true });
const relayNode = await ApiPromise.create({ provider: new WsProvider(RELAY_NODE_WS), noInitWarn: true });
const alice = new Keyring({ type: 'sr25519' }).addFromUri('//Alice');

// A new endpoint key: an Ed25519 key pair from a random seed.
const secret = randomBytes(32);
const endpoint = new Keyring({ type: 'ed25519' }).addFromSeed(secret);
console.log(`Endpoint ${u8aToHex(endpoint.publicKey)}`);

let failures = 0;
const check = (name, cond, extra = '') => {
  console.log(`${cond ? 'OK  ' : 'FAIL'} ${name}${extra ? ' — ' + extra : ''}`);
  if (!cond) failures++;
};

// Connects to the relay with the endpoint key; true when admitted.
const admitted = () =>
  execFileSync(CHECK_BIN, [RELAY_URL, '--secret', secret.toString('hex')])
    .toString()
    .includes('[ok]   relay');

// Submit an extrinsic signed by //Alice and resolve once its block is finalized, surfacing
// dispatch errors (also those of a sudo call, reported in the `Sudid` event). Waiting for
// finality avoids reading a block that a competing collator block later replaces.
function send(tx) {
  return new Promise(async (resolve, reject) => {
    const nonce = await api.rpc.system.accountNextIndex(alice.address);
    tx.signAndSend(alice, { nonce }, ({ status, events, dispatchError }) => {
      if (!status.isFinalized) return;
      const sudid = events.find(({ event }) => api.events.sudo.Sudid.is(event));
      const err =
        dispatchError ?? (sudid && sudid.event.data[0].isErr ? sudid.event.data[0].asErr : null);
      if (err) {
        const d = err.isModule ? api.registry.findMetaError(err.asModule) : null;
        return resolve({ ok: false, error: d ? `${d.section}.${d.name}` : err.toString() });
      }
      resolve({ ok: true, block: status.asFinalized });
    }).catch(reject);
  });
}

// Waits until the relay node's best block is past `blockHash`: the relay reads roles at its best
// block, so a change is visible to it from the next block on.
async function relaySees(blockHash) {
  const target = (await api.rpc.chain.getHeader(blockHash)).number.toNumber();
  for (;;) {
    const best = (await relayNode.rpc.chain.getHeader()).number.toNumber();
    if (best > target) return console.log(`     relay node at block #${best}`);
    await new Promise((r) => setTimeout(r, 1000));
  }
}

async function step(name, tx) {
  const r = await send(tx);
  check(name, r.ok, r.error);
  if (r.ok) await relaySees(r.block);
}

check('unknown endpoint is refused', !admitted());

const proof = endpoint.sign(
  u8aConcat(stringToU8a(TAG_REGISTER), api.genesisHash, alice.publicKey),
);
await step('Alice registers the endpoint', api.tx.acurastP2p.registerEndpoint(endpoint.publicKey, proof));
check('registered endpoint is admitted', admitted());

await step('Alice removes the endpoint', api.tx.acurastP2p.removeEndpoint(endpoint.publicKey));
check('removed endpoint is refused', !admitted());

const node = {
  url: 'https://relay.local.test',
  quicPort: null,
  country: 756,
  operator: u8aToHex(alice.publicKey),
};
await step(
  'Root lists the endpoint as relay node',
  api.tx.sudo.sudo(api.tx.acurastP2p.updateRelayNodes([{ Set: { id: endpoint.publicKey, node } }])),
);
check('relay node is admitted', admitted());

await step(
  'Root removes the relay node',
  api.tx.sudo.sudo(api.tx.acurastP2p.updateRelayNodes([{ Remove: { id: endpoint.publicKey } }])),
);
check('removed relay node is refused', !admitted());

console.log(failures === 0 ? '\nAll checks passed.' : `\n${failures} check(s) failed.`);
await api.disconnect();
await relayNode.disconnect();
process.exit(failures ? 1 : 0);
